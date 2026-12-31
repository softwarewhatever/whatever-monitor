//! How snapshots are saved, so that any moment can be shown again.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::{LongCharts, recordings::rebuild_history};

/// A moment in wall-clock time, in milliseconds since the Unix epoch.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Timestamp(pub u64);

impl Timestamp {
    pub fn now() -> Self {
        let since_epoch = SystemTime::now().duration_since(UNIX_EPOCH);
        Self(since_epoch.unwrap_or_default().as_millis() as u64)
    }

    /// How long after `earlier` this is, or zero if it is not.
    pub fn since(self, earlier: Self) -> Duration {
        Duration::from_millis(self.0.saturating_sub(earlier.0))
    }

    pub fn before(self, duration: Duration) -> Self {
        Self(self.0.saturating_sub(duration.as_millis() as u64))
    }

    pub fn after(self, duration: Duration) -> Self {
        Self(self.0.saturating_add(duration.as_millis() as u64))
    }
}

/// A snapshot that can be saved and restored. Every [`crate::Collector`] must produce one.
///
/// Save only what was measured at that moment. Anything derived from earlier samples, such as a
/// chart's history, belongs in [`Recordable::restore`].
pub trait Recordable: Sized + Send + Sync + 'static {
    /// Names the recording on disk. Never change it, or existing recordings are orphaned.
    const NAME: &'static str;

    /// Increase it whenever the encoding changes, and keep decoding the older versions.
    const VERSION: u16;

    /// Records are at least about this far apart. Raise it for large snapshots.
    const RECORD_EVERY: Duration = Duration::from_secs(1);

    /// How far back [`Recordable::restore`] needs records.
    const LOOKBACK: Duration = Duration::ZERO;

    fn encode(&self, out: &mut Encoder);

    /// Returns `None` for unknown versions and malformed data.
    fn decode(version: u16, input: &mut Decoder) -> Option<Self>;

    /// Writes what is never recorded because it only serves to act on the machine now. It is for who
    /// may do so from another process, such as the app in a sandbox.
    fn encode_live(&self, _: &mut Encoder) {}

    /// Puts back what [`Recordable::encode_live`] wrote. Returns `None` for malformed data.
    fn decode_live(&mut self, _: &mut Decoder) -> Option<()> {
        Some(())
    }

    /// Rebuilds the snapshot as it was at the last of `records`, which are in order and cover
    /// [`Recordable::LOOKBACK`].
    fn restore(mut records: Vec<(Timestamp, Self)>) -> Option<Self> {
        records.pop().map(|(_, snapshot)| snapshot)
    }

    /// How many slots the charts have that [`Recordable::restore`] makes of `records`. Not one for
    /// each: a pause is a slot too.
    fn chart_slots(records: &[(Timestamp, Self)]) -> u64 {
        rebuild_history(records, |_| Some(())).end()
    }

    /// Counts `dropped` more slots as ever added to the charts. [`Recordable::restore`] knows only
    /// those of its records, so without this a chart that is full would not slide on with the next
    /// sample. Implement it if there are charts.
    fn add_dropped_slots(&mut self, _dropped: u64) {}

    /// Whether it has charts, which can then also be of a longer time. If so, implement
    /// [`Recordable::chart_values`] and [`Recordable::with_charts`].
    const HAS_CHARTS: bool = false;

    /// How many records are read of each slot of a long chart. More only help if a short event must
    /// not be missed.
    const RECORDS_PER_SLOT: usize = 12;

    /// What its charts show of this moment, by the line that it belongs to. The name of a line must
    /// tell its device from any other, also from one that takes its place later.
    fn chart_values(&self) -> Vec<(String, f32)> {
        Vec::new()
    }

    /// The same snapshot, with charts made of `charts`.
    fn with_charts(&self, _: &LongCharts) -> Option<Self> {
        None
    }
}

/// Writes values compactly, to be read back in the same order by a [`Decoder`].
#[derive(Debug, Default)]
pub struct Encoder(Vec<u8>);

impl Encoder {
    pub fn into_bytes(self) -> Vec<u8> {
        self.0
    }

    /// Takes fewer bytes the smaller the number is.
    pub fn integer(&mut self, mut value: u64) {
        while value >= 0x80 {
            self.0.push(value as u8 | 0x80);
            value >>= 7;
        }
        self.0.push(value as u8);
    }

    /// IEEE-754 64-bit float in little-endian bytes.
    pub fn f64(&mut self, value: f64) {
        self.0.extend_from_slice(&value.to_le_bytes());
    }

    /// Like [`Encoder::f64`], in half as many bytes.
    pub fn f32(&mut self, value: f32) {
        self.0.extend_from_slice(&value.to_le_bytes());
    }

    /// A number that is not negative, rounded to hundredths.
    pub fn hundredths(&mut self, value: f32) {
        self.integer((value * 100.).round() as u64);
    }

    /// Offset so that freezing temperatures are not negative.
    pub fn celsius(&mut self, value: f32) {
        self.hundredths(value + 273.15);
    }

    pub fn text(&mut self, value: &str) {
        self.integer(value.len() as u64);
        self.0.extend_from_slice(value.as_bytes());
    }

    pub fn flag(&mut self, value: bool) {
        self.integer(value.into());
    }

    pub fn option<T>(&mut self, value: Option<T>, encode: impl FnOnce(&mut Self, T)) {
        self.integer(value.is_some().into());
        if let Some(value) = value {
            encode(self, value);
        }
    }

    pub fn list<T>(&mut self, values: &[T], mut encode: impl FnMut(&mut Self, &T)) {
        self.integer(values.len() as u64);
        for value in values {
            encode(self, value);
        }
    }
}

/// Reads what an [`Encoder`] wrote. Every method returns `None` once the data is not valid.
#[derive(Debug)]
pub struct Decoder<'a>(&'a [u8]);

impl<'a> Decoder<'a> {
    pub fn new(bytes: &'a [u8]) -> Self {
        Self(bytes)
    }

    pub fn integer(&mut self) -> Option<u64> {
        let mut value = 0;
        for shift in (0..64).step_by(7) {
            let (&byte, rest) = self.0.split_first()?;
            self.0 = rest;
            value |= u64::from(byte & 0x7f) << shift;
            if byte & 0x80 == 0 {
                return Some(value);
            }
        }
        None
    }

    pub fn small_integer(&mut self) -> Option<u32> {
        self.integer()?.try_into().ok()
    }

    pub fn f64(&mut self) -> Option<f64> {
        let (bytes, rest) = self.0.split_first_chunk::<8>()?;
        self.0 = rest;
        Some(f64::from_le_bytes(*bytes))
    }

    pub fn f32(&mut self) -> Option<f32> {
        let (bytes, rest) = self.0.split_first_chunk::<4>()?;
        self.0 = rest;
        Some(f32::from_le_bytes(*bytes))
    }

    pub fn hundredths(&mut self) -> Option<f32> {
        Some(self.integer()? as f32 / 100.)
    }

    pub fn celsius(&mut self) -> Option<f32> {
        Some(self.hundredths()? - 273.15)
    }

    pub fn flag(&mut self) -> Option<bool> {
        match self.integer()? {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        }
    }

    pub fn text(&mut self) -> Option<&'a str> {
        let length = self.integer()?.try_into().ok()?;
        let (text, rest) = self.0.split_at_checked(length)?;
        self.0 = rest;
        str::from_utf8(text).ok()
    }

    /// The outer `None` is malformed data; the inner one is an absent value.
    pub fn option<T>(&mut self, decode: impl FnOnce(&mut Self) -> Option<T>) -> Option<Option<T>> {
        match self.integer()? {
            0 => Some(None),
            1 => Some(Some(decode(self)?)),
            _ => None,
        }
    }

    pub fn list<T>(&mut self, mut decode: impl FnMut(&mut Self) -> Option<T>) -> Option<Vec<T>> {
        let length = self.integer()?;
        // Every item takes at least a byte, so a corrupt length cannot loop for long.
        (0..length).map(|_| decode(self)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn f64_round_trips() {
        let values = [
            0.0,
            -0.0,
            1.5,
            -42.125,
            1e-9,
            1.234_567_890_123e12,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::NAN,
        ];
        let mut enc = Encoder::default();
        for &v in &values {
            enc.f64(v);
        }
        let bytes = enc.into_bytes();
        let mut dec = Decoder::new(&bytes);
        for &expected in &values {
            let actual = dec.f64().unwrap();
            if expected.is_nan() {
                assert!(actual.is_nan());
            } else {
                assert_eq!(actual.to_bits(), expected.to_bits());
            }
        }
        assert_eq!(dec.f64(), None);
    }
}
