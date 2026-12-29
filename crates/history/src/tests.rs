use std::{fs, path::Path, time::Instant};

use monitor_core::{Collector, Engine, Failure, LoadFailure};

use super::*;

#[derive(Debug, Clone, PartialEq)]
struct Number(u64);

impl Recordable for Number {
    const NAME: &'static str = "number";
    const VERSION: u16 = 1;
    const RECORD_EVERY: Duration = Duration::from_secs(1);
    const LOOKBACK: Duration = Duration::from_secs(2);

    fn encode(&self, out: &mut Encoder) {
        out.integer(self.0);
    }

    fn decode(_: u16, input: &mut Decoder) -> Option<Self> {
        input.integer().map(Self)
    }

    /// The sum, to show which records it was given.
    fn restore(records: Vec<(Timestamp, Self)>) -> Option<Self> {
        let sum = records.iter().map(|(_, number)| number.0).sum();
        (!records.is_empty()).then_some(Self(sum))
    }

    fn chart_values(&self) -> Vec<(String, f32)> {
        vec![("number".into(), self.0 as f32)]
    }
}

const DAY: Limits = Limits {
    age: Duration::from_secs(24 * 60 * 60),
    bytes: u64::MAX,
};

fn at(seconds: u64) -> Timestamp {
    Timestamp(seconds * 1000)
}

fn record(track: &'static str, seconds: u64, number: u64) -> Record {
    let mut payload = Encoder::default();
    Number(number).encode(&mut payload);
    Record {
        track,
        version: 1,
        time: at(seconds),
        payload: payload.into_bytes(),
    }
}

fn open(dir: &Path, limits: Limits, now: u64) -> (Timeline, fs::File) {
    let (store, lock) = Store::open(dir.to_owned(), limits, at(now)).unwrap();
    let timeline = Timeline {
        store: Arc::new(Mutex::new(store)),
        ..Timeline::default()
    };
    timeline.add_track::<Number>();
    (timeline, lock)
}

fn append(timeline: &Timeline, record: Record) {
    timeline.lock().append(record).unwrap();
}

fn segments(dir: &Path) -> Vec<PathBuf> {
    let entries = fs::read_dir(dir.join("number")).unwrap();
    let mut paths: Vec<_> = entries.map(|entry| entry.unwrap().path()).collect();
    paths.sort();
    paths
}

#[test]
fn restores_any_moment_also_after_reopening() {
    let dir = tempfile::tempdir().unwrap();
    let check = |timeline: &Timeline| {
        assert_eq!(timeline.start(), Some(at(100)));
        assert_eq!(timeline.restore::<Number>(at(99)), None, "before the start");
        assert_eq!(timeline.restore(at(100)), Some(Number(1)));
        assert_eq!(timeline.restore(at(101)), Some(Number(1 + 10)));
        // Two seconds of lookback leave out the first record.
        assert_eq!(timeline.restore(at(103)), Some(Number(10 + 100 + 1000)));
        assert_eq!(timeline.restore(at(106)), Some(Number(10 + 100 + 1000)));
        assert_eq!(timeline.restore::<Number>(at(107)), None, "too old by then");
    };
    let (timeline, lock) = open(dir.path(), DAY, 100);
    for (seconds, number) in [(100, 1), (101, 10), (102, 100), (103, 1000)] {
        append(&timeline, record("number", seconds, number));
    }
    check(&timeline);
    drop((timeline, lock));
    check(&open(dir.path(), DAY, 110).0);
}

#[test]
fn survives_a_record_cut_short_and_a_damaged_one() {
    let dir = tempfile::tempdir().unwrap();
    let (timeline, lock) = open(dir.path(), DAY, 100);
    for seconds in [100, 110, 120] {
        append(&timeline, record("number", seconds, seconds));
    }
    drop((timeline, lock));

    let path = &segments(dir.path())[0];
    let mut bytes = fs::read(path).unwrap();
    let record_len = bytes.len() / 3;
    bytes.pop(); // cuts the third
    bytes[record_len * 2 - 1] ^= 1; // damages the second
    fs::write(path, bytes).unwrap();

    let (timeline, _lock) = open(dir.path(), DAY, 130);
    assert_eq!(timeline.restore(at(100)), Some(Number(100)));
    assert_eq!(timeline.restore::<Number>(at(110)), None);
    assert_eq!(timeline.restore::<Number>(at(120)), None);
    // New records go to a new segment, not after the damage.
    append(&timeline, record("number", 130, 5));
    assert_eq!(timeline.restore(at(130)), Some(Number(5)));
    assert_eq!(segments(dir.path()).len(), 2);
}

#[test]
fn deletes_segments_that_are_too_old() {
    let dir = tempfile::tempdir().unwrap();
    let limits = Limits {
        age: Duration::from_secs(2 * 60 * 60),
        ..DAY
    };
    let (timeline, _lock) = open(dir.path(), limits, 0);
    let hour = 60 * 60;
    for index in 0..5 {
        append(&timeline, record("number", index * hour, index));
    }
    assert_eq!(timeline.start(), Some(at(2 * hour)));
    assert_eq!(segments(dir.path()).len(), 3);
}

#[test]
fn deletes_the_oldest_of_any_track_to_stay_within_size() {
    let dir = tempfile::tempdir().unwrap();
    let limits = Limits { bytes: 80, ..DAY };
    let (timeline, _lock) = open(dir.path(), limits, 0);
    let hour = 60 * 60;
    append(&timeline, record("other", 0, 1));
    append(&timeline, record("other", hour, 1));
    for index in 2..5 {
        append(&timeline, record("number", index * hour, index));
    }
    // Each record is its own 19-byte segment here, so four fit.
    assert_eq!(timeline.start(), Some(at(hour)));
    assert_eq!(timeline.restore(at(4 * hour)), Some(Number(4)));
}

#[test]
fn a_clock_set_back_does_not_break_the_order() {
    let dir = tempfile::tempdir().unwrap();
    let (timeline, _lock) = open(dir.path(), DAY, 0);
    append(&timeline, record("number", 500, 1));
    append(&timeline, record("number", 100, 2));
    append(&timeline, record("number", 110, 3));
    assert_eq!(timeline.restore(at(100)), Some(Number(2)));
    assert_eq!(timeline.restore(at(500)), Some(Number(1)));
}

#[test]
fn only_one_instance_may_use_a_folder() {
    let dir = tempfile::tempdir().unwrap();
    let _first = open(dir.path(), DAY, 0);
    assert!(Store::open(dir.path().to_owned(), DAY, at(0)).is_err());
}

struct Counter(u64);

impl LoadFailure for Counter {
    fn load_failures(&self) -> Vec<Failure> {
        Vec::new()
    }
}

impl Collector for Counter {
    type Output = Number;

    fn interval(&self) -> Duration {
        Duration::from_millis(1)
    }

    fn collect(&mut self) -> Number {
        self.0 += 1;
        Number(self.0)
    }
}

#[test]
fn records_a_topic_only_while_on_and_no_more_often_than_asked() {
    let dir = tempfile::tempdir().unwrap();
    let recorder = Recorder::open(dir.path().to_owned(), DAY);
    let (mut engine, _wakes) = Engine::new();
    let topic = engine.register(Counter(0));
    recorder.add_topic(&topic);
    let _guard = topic.subscribe();

    thread::sleep(Duration::from_millis(50));
    assert_eq!(recorder.timeline().start(), None);

    recorder.set_recording(true);
    let start = Instant::now();
    while recorder.timeline().start().is_none() {
        assert!(start.elapsed() < Duration::from_secs(5), "nothing recorded");
        thread::sleep(Duration::from_millis(1));
    }
    thread::sleep(Duration::from_millis(100));
    let now = Timestamp::now();
    let entries = recorder.timeline().lock().entries(
        Number::NAME,
        now,
        Duration::MAX,
        Duration::from_secs(60),
    );
    assert_eq!(entries.len(), 1, "a thousand per second were on offer");
}

#[test]
fn a_stretch_ends_where_there_is_nothing_to_restore() {
    let dir = tempfile::tempdir().unwrap();
    let (timeline, _lock) = open(dir.path(), DAY, 100);
    for seconds in [100, 101, 104, 110, 111] {
        append(&timeline, record("number", seconds, 1));
    }
    // Nothing can show it, so it does not count.
    append(&timeline, record("from-the-future", 120, 1));
    let stretch = |from, to| Stretch {
        from: at(from),
        to: at(to),
    };
    let all = timeline.stretches(at(0), at(200));
    assert_eq!(all, [stretch(100, 107), stretch(110, 114)]);
    for seconds in 90..130 {
        let time = at(seconds);
        let within = all.iter().any(|s| (s.from..=s.to).contains(&time));
        let restored = timeline.restore::<Number>(time).is_some();
        assert_eq!(within, restored, "at {seconds}");
    }
    // Also from a record before the range.
    assert_eq!(
        timeline.stretches(at(106), at(112)),
        [stretch(106, 107), stretch(110, 112)]
    );
    assert_eq!(timeline.stretches(at(150), at(160)), []);
}

#[test]
fn levels_are_the_averages_of_periods_with_records() {
    let dir = tempfile::tempdir().unwrap();
    let (timeline, _lock) = open(dir.path(), DAY, 100);
    for (seconds, number) in [(100, 2), (104, 4), (109, 9), (110, 7), (131, 8)] {
        append(&timeline, record("number", seconds, number));
    }
    let levels = |from, to| {
        timeline.levels(at(from), at(to), Duration::from_secs(10), |n: &Number| {
            (n.0 != 9).then_some(n.0 as f32)
        })
    };
    assert_eq!(
        levels(100, 200),
        [(at(100), 3.), (at(110), 7.), (at(130), 8.)]
    );
    assert_eq!(levels(140, 200), []);

    // Far more records than are read still span the whole period.
    for seconds in 1000..2000 {
        append(&timeline, record("number", seconds, seconds));
    }
    let level = timeline.levels(
        at(1000),
        at(1999),
        Duration::from_secs(1000),
        |n: &Number| Some(n.0 as f32),
    );
    let [(start, average)] = level[..] else {
        panic!("{level:?}")
    };
    assert_eq!(start, at(1000));
    assert!((1400. ..1600.).contains(&average), "{average}");
}

#[test]
fn raw_records_match_restore() {
    let dir = tempfile::tempdir().unwrap();
    let (timeline, _lock) = open(dir.path(), DAY, 100);
    for (seconds, number) in [(10, 10), (11, 20), (12, 30)] {
        append(&timeline, record("number", seconds, number));
    }
    let raw = timeline.raw_records::<Number>(at(12));
    assert_eq!(raw.len(), 3);
    let decoded: Vec<_> = raw
        .into_iter()
        .map(|(time, version, payload)| {
            (
                time,
                Number::decode(version, &mut Decoder::new(&payload)).unwrap(),
            )
        })
        .collect();
    assert_eq!(Number::restore(decoded), timeline.restore::<Number>(at(12)));
}

#[test]
fn charts_average_what_was_recorded_and_keep_gaps() {
    let dir = tempfile::tempdir().unwrap();
    let (timeline, _lock) = open(dir.path(), DAY, 10_000);
    for (seconds, number) in [(9400, 7), (9730, 10), (9750, 20), (9980, 40), (10_100, 99)] {
        append(&timeline, record(Number::NAME, seconds, number));
    }
    let slot = Duration::from_secs(60);
    let charts = timeline.charts::<Number>(at(10_000), slot);
    let numbers = charts.means("number").unwrap();
    let known: Vec<_> = numbers.iter().flatten().copied().collect();
    assert_eq!(known, [7., 15., 40.], "and nothing after that moment");
    // From 9720 to 9780 is one slot, and the last begins at 9960.
    let latest = &numbers[numbers.len() - 5..];
    assert_eq!(latest, [Some(15.), None, None, None, Some(40.)]);
}
