//! Charts of a longer time than a snapshot has the history of.
//!
//! They have as many samples as the others, but each is the average of a longer time. They are made
//! of values that only have a name, so that recordings, live snapshots and agents can all add to
//! them, whatever the snapshot is.

use std::{
    collections::{BTreeMap, HashMap},
    sync::Arc,
    time::Duration,
};

use serde::{Deserialize, Serialize};

use crate::{Decoder, Encoder, History, Recordable, Timestamp};

/// How much time the charts show. Settings save it, so rename one only with
/// `#[serde(alias = "...")]`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ChartSpan {
    /// What every snapshot comes with. What is measured less often shows more time.
    #[default]
    Minute,
    FiveMinutes,
    QuarterHour,
    Hour,
    SixHours,
    Day,
}

impl ChartSpan {
    pub const ALL: [Self; 6] = [
        Self::Minute,
        Self::FiveMinutes,
        Self::QuarterHour,
        Self::Hour,
        Self::SixHours,
        Self::Day,
    ];

    /// How long each sample stands for. `None` if they are as they were measured.
    pub fn slot(self) -> Option<Duration> {
        let minutes = match self {
            Self::Minute => return None,
            Self::FiveMinutes => 5,
            Self::QuarterHour => 15,
            Self::Hour => 60,
            Self::SixHours => 6 * 60,
            Self::Day => 24 * 60,
        };
        Some(Duration::from_secs(minutes * 60) / LongCharts::LEN as u32)
    }
}

/// What was measured of one line during one slot.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Tally {
    mean: f64,
    count: u64,
    lowest: f32,
}

impl Tally {
    fn of(value: f32) -> Self {
        Self {
            mean: value.into(),
            count: 1,
            lowest: value,
        }
    }

    fn add(&mut self, other: Self) {
        let count = self.count + other.count;
        self.mean += (other.mean - self.mean) * other.count as f64 / count as f64;
        self.count = count;
        self.lowest = self.lowest.min(other.lowest);
    }
}

/// The values behind the charts of a snapshot, by the line that they belong to and the slot of time
/// that they were measured in. Slots start at round moments, so a sample stays the same while newer
/// ones arrive.
#[derive(Debug, Clone, PartialEq)]
pub struct LongCharts {
    /// In milliseconds.
    slot: u64,
    /// Values further apart than this, in milliseconds, have a gap between them.
    longest_wait: u64,
    /// The latest moment that anything was added of.
    latest: Option<Timestamp>,
    /// How many slots there were since the epoch, with the current one.
    end: u64,
    lines: HashMap<String, BTreeMap<u64, Tally>>,
}

impl LongCharts {
    pub const LEN: usize = History::<()>::LEN;

    /// For the snapshots of `T`.
    pub fn new<T: Recordable>(slot: Duration) -> Self {
        Self {
            slot: (slot.as_millis() as u64).max(1),
            longest_wait: (T::RECORD_EVERY * 3).as_millis() as u64,
            latest: None,
            end: 0,
            lines: HashMap::new(),
        }
    }

    /// When the oldest slot of charts that end at `to` starts.
    pub fn start(to: Timestamp, slot: Duration) -> Timestamp {
        let slot = (slot.as_millis() as u64).max(1);
        Timestamp((to.0 / slot).saturating_sub(Self::LEN as u64 - 1) * slot)
    }

    /// Adds what was measured at `time`. Mostly that is later than all before.
    pub fn add(&mut self, time: Timestamp, values: impl IntoIterator<Item = (String, f32)>) {
        let slot = time.0 / self.slot;
        if slot + (Self::LEN as u64) < self.end {
            // The clock was set back. What was measured by the other one is of no use.
            self.lines.clear();
            self.latest = None;
            self.end = 0;
        }
        // Slots may be as short as the time between two samples, and one a little late leaves its
        // slot empty. Nothing was missed then.
        let first = match self.latest {
            Some(latest) if time > latest && time.0 - latest.0 <= self.longest_wait => {
                (latest.0 / self.slot + 1).min(slot)
            }
            _ => slot,
        };
        for (line, value) in values {
            if !value.is_finite() {
                continue;
            }
            let slots = self.lines.entry(line).or_default();
            for slot in first..=slot {
                add(slots, slot, Tally::of(value));
            }
        }
        self.latest = self.latest.max(Some(time));
        self.end = self.end.max(slot + 1);
        self.drop_old();
    }

    /// Adds what others have, which must be of other snapshots and in slots as long.
    pub fn merge(&mut self, other: Self) {
        if self.slot != other.slot {
            return;
        }
        for (line, others) in other.lines {
            let slots = self.lines.entry(line).or_default();
            for (slot, tally) in others {
                add(slots, slot, tally);
            }
        }
        self.latest = self.latest.max(other.latest);
        self.end = self.end.max(other.end);
        self.drop_old();
    }

    fn drop_old(&mut self) {
        let first = self.end.saturating_sub(Self::LEN as u64);
        self.lines.retain(|_, slots| {
            while slots
                .first_key_value()
                .is_some_and(|(slot, _)| *slot < first)
            {
                slots.pop_first();
            }
            !slots.is_empty()
        });
    }

    /// How long each sample stands for.
    pub fn slot(&self) -> Duration {
        Duration::from_millis(self.slot)
    }

    /// Slots ever, so that a chart knows how far to slide.
    pub fn end(&self) -> u64 {
        self.end
    }

    /// The average of each slot, oldest first, or `None` where nothing was measured. Without it, that
    /// was all along.
    pub fn means(&self, line: &str) -> Option<Arc<[Option<f32>]>> {
        self.samples(line, |tally| tally.mean as f32)
    }

    /// Like [`Self::means`], with the lowest value of each slot. An average would hide that something
    /// was down for a while.
    pub fn lowest(&self, line: &str) -> Option<Arc<[Option<f32>]>> {
        self.samples(line, |tally| tally.lowest)
    }

    fn samples(&self, line: &str, value: fn(&Tally) -> f32) -> Option<Arc<[Option<f32>]>> {
        let slots = self.lines.get(line)?;
        let first = self.end.saturating_sub(Self::LEN as u64);
        let sample = |slot| slots.get(&slot).map(value);
        Some((first..self.end).map(sample).collect())
    }

    pub fn encode(&self, out: &mut Encoder) {
        out.integer(self.slot);
        out.integer(self.longest_wait);
        out.option(self.latest, |out, time| out.integer(time.0));
        out.integer(self.end);
        let lines: Vec<_> = self.lines.iter().collect();
        out.list(&lines, |out, (line, slots)| {
            out.text(line);
            let slots: Vec<_> = slots.iter().collect();
            out.list(&slots, |out, (slot, tally)| {
                // Small, as they are the latest ones.
                out.integer(self.end.saturating_sub(**slot));
                out.f32(tally.mean as f32);
                out.integer(tally.count);
                out.f32(tally.lowest);
            });
        });
    }

    /// Returns `None` for malformed data.
    pub fn decode(input: &mut Decoder) -> Option<Self> {
        let slot = input.integer().filter(|slot| *slot > 0)?;
        let longest_wait = input.integer()?;
        let latest = input.option(|input| input.integer().map(Timestamp))?;
        let end = input.integer()?;
        let lines = input.list(|input| {
            let line = input.text()?.to_owned();
            let slots = input.list(|input| {
                let slot = end.checked_sub(input.integer()?)?;
                let tally = Tally {
                    mean: input.f32()?.into(),
                    count: input.integer().filter(|count| *count > 0)?,
                    lowest: input.f32()?,
                };
                Some((slot, tally))
            })?;
            Some((line, slots.into_iter().collect()))
        })?;
        Some(Self {
            slot,
            longest_wait,
            latest,
            end,
            lines: lines.into_iter().collect(),
        })
    }
}

fn add(slots: &mut BTreeMap<u64, Tally>, slot: u64, tally: Tally) {
    let known = slots.entry(slot).and_modify(|known| known.add(tally));
    known.or_insert(tally);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CpuSnapshot, SsdSnapshot};

    const MINUTE: Duration = Duration::from_secs(60);

    fn at(seconds: u64) -> Timestamp {
        Timestamp(seconds * 1000)
    }

    fn value(value: f32) -> [(String, f32); 1] {
        [("line".to_owned(), value)]
    }

    fn latest(charts: &LongCharts, count: usize) -> Vec<Option<f32>> {
        let samples = charts.means("line").unwrap();
        samples[samples.len() - count..].to_vec()
    }

    #[test]
    fn a_sample_is_the_average_of_its_slot() {
        let mut charts = LongCharts::new::<CpuSnapshot>(MINUTE);
        for second in 0..150 {
            charts.add(at(second), value(if second < 60 { 10. } else { 30. }));
        }
        charts.add(at(150), value(91.));
        assert_eq!(charts.end(), 3);
        let samples = charts.means("line").unwrap();
        assert_eq!(samples[..2], [Some(10.), Some(30.)]);
        assert!((samples[2].unwrap() - 31.967).abs() < 0.01);
        assert_eq!(charts.lowest("line").unwrap()[2], Some(30.));
        assert_eq!(charts.means("other"), None);
    }

    #[test]
    fn gaps_stay_but_a_late_sample_makes_none() {
        let slot = Duration::from_secs(5);
        let mut charts = LongCharts::new::<SsdSnapshot>(slot);
        // One every five seconds, and one of them late.
        for (second, sample) in [(4, 1.), (11, 2.), (14, 3.), (60, 4.)] {
            charts.add(at(second), value(sample));
        }
        let samples = charts.means("line").unwrap();
        assert_eq!(samples[..4], [Some(1.), Some(2.), Some(2.5), None]);
        assert_eq!(samples[11..], [None, Some(4.)]);
    }

    #[test]
    fn it_keeps_as_many_slots_as_any_chart() {
        let mut charts = LongCharts::new::<CpuSnapshot>(MINUTE);
        for minute in 0..100 {
            charts.add(at(minute * 60), value(minute as f32));
        }
        let samples = charts.means("line").unwrap();
        assert_eq!(samples.len(), LongCharts::LEN);
        assert_eq!((samples[0], samples[59]), (Some(40.), Some(99.)));
        assert_eq!(LongCharts::start(at(99 * 60 + 7), MINUTE), at(40 * 60));

        // What is gone for long leaves nothing behind.
        for minute in 100..160 {
            charts.add(at(minute * 60), [("other".to_owned(), 1.)]);
        }
        assert_eq!(charts.means("line"), None);
        // The clock was set back by an hour and more.
        charts.add(at(60), value(5.));
        assert_eq!((charts.end(), latest(&charts, 1)), (2, vec![Some(5.)]));
    }

    #[test]
    fn what_was_recorded_joins_what_is_live() {
        let whole = |range: std::ops::Range<u64>| {
            let mut charts = LongCharts::new::<CpuSnapshot>(MINUTE);
            for second in range {
                charts.add(at(second), value((second % 7) as f32));
            }
            charts
        };
        let mut joined = whole(0..100);
        joined.merge(whole(100..200));
        let (joined, whole) = (latest(&joined, 4), latest(&whole(0..200), 4));
        for (joined, whole) in joined.into_iter().zip(whole) {
            assert!((joined.unwrap() - whole.unwrap()).abs() < 0.001);
        }
    }

    #[test]
    fn they_survive_a_round_trip() {
        let mut charts = LongCharts::new::<CpuSnapshot>(MINUTE);
        for second in [0, 1, 2, 300] {
            charts.add(at(second), value(second as f32));
        }
        let mut out = Encoder::default();
        charts.encode(&mut out);
        let bytes = out.into_bytes();
        assert_eq!(LongCharts::decode(&mut Decoder::new(&bytes)), Some(charts));
        assert_eq!(LongCharts::decode(&mut Decoder::new(&bytes[..9])), None);
    }

    #[test]
    fn every_span_is_divided_into_whole_seconds() {
        let slots = ChartSpan::ALL.map(|span| span.slot().map(|slot| slot.as_secs_f32()));
        assert_eq!(
            slots,
            [
                None,
                Some(5.),
                Some(15.),
                Some(60.),
                Some(360.),
                Some(1440.)
            ]
        );
    }
}
