//! Disks: how busy they are, how full, and what they are.

mod activity;
pub(crate) mod drives;
pub(crate) mod volumes;

use std::time::{Duration, Instant};

use monitor_core::{
    Cadence, Collector, Disk, DiskHistory, DiskSnapshot, Failure, FailureLog, LoadFailure, Step,
};

use crate::{pressure, sysfs::Attribute};
use activity::{ActivityMeter, Counters};
use drives::Drives;

/// Every disk, with a minute of history. Disks may come and go at any time.
pub struct DiskCollector {
    cadence: Cadence,
    drives: Drives<State>,
    history: DiskHistory,
    failures: FailureLog,
}

/// What is kept for each disk while it is there.
struct State {
    counters: Attribute,
    meter: ActivityMeter,
}

impl DiskCollector {
    pub fn new() -> Self {
        Self {
            cadence: Cadence::new(Duration::from_secs(1)),
            drives: Drives::default(),
            history: DiskHistory::default(),
            failures: FailureLog::default(),
        }
    }

    fn sample(&mut self, step: Step, mut snapshot: DiskSnapshot) -> DiskSnapshot {
        match step {
            Step::TooSoon => {}
            Step::Baseline => self.history.mark_gap(),
            Step::Delta => self.history.push(snapshot.measured()),
        }
        snapshot.set_history(&self.history);
        snapshot
    }
}

impl Default for DiskCollector {
    fn default() -> Self {
        Self::new()
    }
}

impl LoadFailure for DiskCollector {
    fn load_failures(&self) -> Vec<Failure> {
        let descriptions = self.drives.iter().map(|drive| &drive.failures);
        descriptions
            .chain([&self.failures])
            .flat_map(FailureLog::failures)
            .cloned()
            .collect()
    }
}

impl Collector for DiskCollector {
    type Output = DiskSnapshot;

    fn interval(&self) -> Duration {
        self.cadence.interval()
    }

    fn collect(&mut self) -> DiskSnapshot {
        let now = Instant::now();
        let step = self.cadence.step(now);
        self.failures.clear();
        let failures = &mut self.failures;
        self.drives.refresh(failures, |path, _| State {
            counters: Attribute::open(path.join("stat")),
            meter: ActivityMeter::default(),
        });
        let volumes = volumes::read(failures);
        let disks = self.drives.iter_mut().map(|drive| {
            let State { counters, meter } = &mut drive.state;
            let name = &drive.info.name;
            let count = counters.text().and_then(|text| Counters::parse(&text));
            let count = counters.load(format!("Activity of {name}"), count, failures);
            Disk {
                activity: meter.sample(step, now, count),
                volumes: volumes.on(name),
                info: drive.info.clone(),
                ..Default::default()
            }
        });
        let snapshot = DiskSnapshot {
            disks: disks.collect(),
            pressure: failures.load(
                "Waiting for I/O",
                pressure::IO,
                pressure::read(pressure::IO),
            ),
            history_end: 0,
        };
        self.sample(step, snapshot)
    }
}

#[cfg(test)]
mod tests {
    use monitor_core::{DiskMetric, Pressure};

    use super::*;

    #[test]
    fn a_pause_leaves_one_gap_in_the_history() {
        let waiting = |some| DiskSnapshot {
            disks: vec![Disk::default()],
            pressure: Some(Pressure { some, full: 0. }),
            history_end: 0,
        };
        let mut collector = DiskCollector::new();
        collector.sample(Step::Baseline, waiting(5.));
        collector.sample(Step::Delta, waiting(10.));
        collector.sample(Step::TooSoon, waiting(15.));
        collector.sample(Step::Baseline, waiting(20.));
        let last = collector.sample(Step::Delta, waiting(30.));
        let history = &last.disks[0].history;
        let waiting = history.get(DiskMetric::Waiting).unwrap();
        assert_eq!(**waiting, [Some(10.), None, Some(30.)]);
        assert_eq!(history.get(DiskMetric::Busy), None);
        assert_eq!(last.history_end, 3);
    }

    /// Run it with `--ignored --nocapture` to see what this machine reports, and how long it takes.
    #[test]
    #[ignore = "depends on the machine"]
    fn shows_this_machine() {
        let mut collector = DiskCollector::new();
        for _ in 0..4 {
            let start = Instant::now();
            let snapshot = collector.collect();
            println!("{:?}: {snapshot:#?}", start.elapsed());
            println!("{:#?}", collector.load_failures());
            std::thread::sleep(collector.interval());
        }
    }
}
