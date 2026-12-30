//! Records every snapshot to disk, and restores what any of them was at a past moment.

mod store;

use std::{
    io,
    path::PathBuf,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering},
        mpsc::{SyncSender, sync_channel},
    },
    thread,
    time::Duration,
};

use monitor_core::{Decoder, Encoder, LongCharts, Recordable, Timestamp, TopicHandle};

use store::{Record, Store};

/// How much to keep. The oldest recordings are deleted first.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub age: Duration,
    pub bytes: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            age: Duration::from_secs(24 * 60 * 60),
            bytes: 500 * 1000 * 1000,
        }
    }
}

/// Writes snapshots to disk, on a thread of its own.
pub struct Recorder {
    timeline: Timeline,
    queue: SyncSender<Record>,
    recording: Arc<AtomicBool>,
}

impl Recorder {
    /// Opens the recordings in `dir`, creating it if needed. That happens in the background: until
    /// it is done, the timeline is empty. If it fails, or another instance of the app is using
    /// `dir`, nothing is recorded.
    pub fn open(dir: PathBuf, limits: Limits) -> Self {
        let timeline = Timeline::default();
        let (queue, records) = sync_channel::<Record>(64);
        let shared = timeline.clone();
        let run = move || -> io::Result<()> {
            let (store, lock) = Store::open(dir, limits, Timestamp::now())?;
            *shared.lock() = store;
            for record in records {
                if let Err(error) = shared.lock().append(record) {
                    log::warn!("could not record a snapshot: {error}");
                }
            }
            drop(lock);
            Ok(())
        };
        thread::Builder::new()
            .name("recorder".to_owned())
            .spawn(move || {
                if let Err(error) = run() {
                    log::warn!("history is unavailable: {error}");
                }
            })
            .expect("failed to spawn the recorder thread");
        Self {
            timeline,
            queue,
            recording: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn timeline(&self) -> &Timeline {
        &self.timeline
    }

    /// Off by default. Recording does not by itself keep collectors running.
    pub fn set_recording(&self, on: bool) {
        self.recording.store(on, Ordering::Relaxed);
    }

    /// Records the topic's snapshots whenever recording is on.
    pub fn add_topic<T: Recordable>(&self, topic: &TopicHandle<T>) {
        self.timeline.add_track::<T>();
        let queue = self.queue.clone();
        let recording = self.recording.clone();
        // A little less than the target, so that a sample slightly early is not skipped.
        let spacing = T::RECORD_EVERY * 9 / 10;
        let last = Mutex::new(None::<Timestamp>);
        topic.tap(move |snapshot| {
            if !recording.load(Ordering::Relaxed) {
                return;
            }
            let time = Timestamp::now();
            let mut last = last.lock().unwrap_or_else(PoisonError::into_inner);
            // Also true if the clock was set back.
            if last.is_some_and(|last| time >= last && time.since(last) < spacing) {
                return;
            }
            let mut payload = Encoder::default();
            snapshot.encode(&mut payload);
            let record = Record {
                track: T::NAME,
                version: T::VERSION,
                time,
                payload: payload.into_bytes(),
            };
            // Never holds a collector up: if the disk cannot keep up, records are dropped.
            if queue.try_send(record).is_ok() {
                *last = Some(time);
            }
        });
    }
}

/// Answers what each snapshot was at any recorded moment. Clones share the same recordings.
#[derive(Clone, Default)]
pub struct Timeline {
    store: Arc<Mutex<Store>>,
    /// The kinds of snapshot that can be restored, and for how long each record is in force. There
    /// may be recordings of others, from another version of the app.
    tracks: Arc<Mutex<Vec<(&'static str, Duration)>>>,
}

/// A stretch of time throughout which something was recorded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stretch {
    pub from: Timestamp,
    pub to: Timestamp,
}

impl Timeline {
    fn lock(&self) -> MutexGuard<'_, Store> {
        self.store.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn tracks(&self) -> MutexGuard<'_, Vec<(&'static str, Duration)>> {
        self.tracks.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn add_track<T: Recordable>(&self) {
        self.tracks().push((T::NAME, max_age::<T>()));
    }

    /// The oldest recorded moment.
    pub fn start(&self) -> Option<Timestamp> {
        self.lock().start()
    }

    /// The snapshot as it was at `time`: the latest one recorded by then, unless it is too old to
    /// still describe that moment. Reads from disk.
    pub fn restore<T: Recordable>(&self, time: Timestamp) -> Option<T> {
        let entries = self
            .lock()
            .entries(T::NAME, time, max_age::<T>(), T::LOOKBACK);
        let records = entries.into_iter().filter_map(|entry| {
            let payload = entry.read()?;
            let snapshot = T::decode(entry.version, &mut Decoder::new(&payload))?;
            Some((entry.time, snapshot))
        });
        T::restore(records.collect())
    }

    /// The raw encoded records needed to restore `T` at `time`, covering [`Recordable::LOOKBACK`].
    /// Reads from disk without decoding payloads.
    pub fn raw_records<T: Recordable>(&self, time: Timestamp) -> Vec<(Timestamp, u16, Vec<u8>)> {
        let entries = self
            .lock()
            .entries(T::NAME, time, max_age::<T>(), T::LOOKBACK);
        entries
            .into_iter()
            .filter_map(|entry| Some((entry.time, entry.version, entry.read()?)))
            .collect()
    }

    /// When, between `from` and `to`, there is anything to restore. In order, and apart from each
    /// other. Does not read from disk, but takes a while if there are many records.
    pub fn stretches(&self, from: Timestamp, to: Timestamp) -> Vec<Stretch> {
        let tracks = self.tracks().clone();
        let mut stretches: Vec<Stretch> = tracks
            .into_iter()
            // One lock each, so that nobody waits for all of them.
            .flat_map(|(name, max_age)| self.lock().stretches(name, from, to, max_age))
            .collect();
        stretches.sort_by_key(|stretch| stretch.from);
        store::merge(stretches)
    }

    /// The average `level` of the snapshots recorded in each period of `every`, by when the period
    /// starts. Leaves out the periods without any. Of many snapshots in a period, only some spread
    /// over it count. Reads from disk.
    pub fn levels<T: Recordable>(
        &self,
        from: Timestamp,
        to: Timestamp,
        every: Duration,
        level: impl Fn(&T) -> Option<f32>,
    ) -> Vec<(Timestamp, f32)> {
        const MOST: usize = 12;
        let periods = self.lock().samples(T::NAME, from, to, every, MOST);
        let average = |entries: Vec<store::Entry>| {
            let (mut sum, mut count) = (0., 0);
            for entry in entries {
                let level = entry.read().and_then(|payload| {
                    level(&T::decode(entry.version, &mut Decoder::new(&payload))?)
                });
                if let Some(level) = level {
                    sum += level;
                    count += 1;
                }
            }
            (count > 0).then_some(sum / count as f32)
        };
        periods
            .into_iter()
            .filter_map(|(start, entries)| Some((start, average(entries)?)))
            .collect()
    }

    /// What the charts of `T` are made of if they end at `to` and each sample is of a `slot`. Reads
    /// from disk.
    pub fn charts<T: Recordable>(&self, to: Timestamp, slot: Duration) -> LongCharts {
        let mut charts = LongCharts::new::<T>(slot);
        let from = LongCharts::start(to, slot);
        let slots = self
            .lock()
            .samples(T::NAME, from, to, slot, T::RECORDS_PER_SLOT);
        for entry in slots.into_iter().flat_map(|(_, entries)| entries) {
            let snapshot = entry
                .read()
                .and_then(|payload| T::decode(entry.version, &mut Decoder::new(&payload)));
            if let Some(snapshot) = snapshot {
                charts.add(entry.time, snapshot.chart_values());
            }
        }
        charts
    }
}

/// How long a record still describes the moments after it.
fn max_age<T: Recordable>() -> Duration {
    T::RECORD_EVERY * 3
}

#[cfg(test)]
mod tests;
