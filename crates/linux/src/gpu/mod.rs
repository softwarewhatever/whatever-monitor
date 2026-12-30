//! Graphics cards. Each brand reports them in its own way, so each has a [`card::Adapter`].

mod amd;
mod amd_memory;
mod card;
mod clients;
mod engines;
mod names;
mod usage;

use std::time::{Duration, Instant};

use monitor_core::{
    Cadence, Collector, Failure, FailureCause, FailureLog, GpuHistory, GpuInfo, GpuSnapshot,
    LoadFailure, SensorHistory, Step,
};

use card::Card;
use clients::Clients;
use engines::EngineMeter;

pub(crate) use usage::UsageMeter;

/// Every graphics card, with a minute of history.
pub struct GpuCollector {
    cadence: Cadence,
    /// Discovered on the first sample, so on the collector's thread and only if anyone subscribes.
    cards: Option<Vec<Card>>,
    clients: Clients,
    engines: EngineMeter,
    history: GpuHistory,
    temperatures: SensorHistory<GpuInfo>,
    power: SensorHistory<GpuInfo>,
    /// Of what is read only once.
    lasting_failures: FailureLog,
    failures: FailureLog,
}

impl GpuCollector {
    pub fn new() -> Self {
        Self {
            cadence: Cadence::new(Duration::from_secs(1)),
            cards: None,
            clients: Clients::new("/proc"),
            engines: EngineMeter::default(),
            history: GpuHistory::default(),
            temperatures: SensorHistory::default(),
            power: SensorHistory::default(),
            lasting_failures: FailureLog::default(),
            failures: FailureLog::default(),
        }
    }

    fn sample(&mut self, step: Step, mut snapshot: GpuSnapshot) -> GpuSnapshot {
        match step {
            Step::TooSoon => {}
            Step::Baseline => {
                self.history.mark_gap();
                self.temperatures.mark_gap();
                self.power.mark_gap();
            }
            Step::Delta => {
                self.history.push(snapshot.measured());
                self.temperatures.push(snapshot.measured_temperatures());
                self.power.push(snapshot.measured_power());
            }
        }
        snapshot.set_history(&self.history);
        snapshot.set_temperatures(&self.temperatures);
        snapshot.set_power(&self.power);
        snapshot
    }
}

impl Default for GpuCollector {
    fn default() -> Self {
        Self::new()
    }
}

impl LoadFailure for GpuCollector {
    fn load_failures(&self) -> Vec<Failure> {
        [&self.lasting_failures, &self.failures]
            .into_iter()
            .flat_map(FailureLog::failures)
            .cloned()
            .collect()
    }
}

impl Collector for GpuCollector {
    type Output = GpuSnapshot;

    fn interval(&self) -> Duration {
        self.cadence.interval()
    }

    fn collect(&mut self) -> GpuSnapshot {
        let now = Instant::now();
        let step = self.cadence.step(now);
        self.failures.clear();
        let failures = &mut self.failures;
        let cards = self
            .cards
            .get_or_insert_with(|| card::discover(&mut self.lasting_failures));
        if step != Step::TooSoon && cards.iter().any(Card::has_adapter) {
            let scan = self.clients.scan(now);
            self.engines.sample(step, now, scan);
        }
        let loads = self.engines.loads();
        if step == Step::Delta && loads.is_none() && cards.iter().any(Card::has_adapter) {
            failures.add("Engines", engines::SOURCE, FailureCause::Missing);
        }
        let snapshot = GpuSnapshot {
            gpus: cards
                .iter()
                .map(|card| card.read(loads, failures))
                .collect(),
            history_end: 0,
        };
        self.sample(step, snapshot)
    }
}

#[cfg(test)]
mod tests {
    use monitor_core::{Gpu, GpuMetric, GpuReadings};

    use super::*;

    #[test]
    fn a_pause_leaves_one_gap_in_the_history() {
        let used = |usage| GpuSnapshot {
            gpus: vec![Gpu {
                readings: GpuReadings {
                    usage,
                    temperature_celsius: usage,
                    power_watts: usage,
                    ..Default::default()
                },
                ..Default::default()
            }],
            history_end: 0,
        };
        let mut collector = GpuCollector::new();
        collector.sample(Step::Baseline, used(Some(5.)));
        collector.sample(Step::Delta, used(Some(10.)));
        collector.sample(Step::TooSoon, used(Some(15.)));
        collector.sample(Step::Baseline, used(Some(20.)));
        collector.sample(Step::Delta, used(None));
        let last = collector.sample(Step::Delta, used(Some(30.)));
        let usage = last.gpus[0].history.get(GpuMetric::Usage).unwrap();
        assert_eq!(**usage, [Some(10.), None, None, Some(30.)]);
        assert_eq!(last.history_end, 4);
        assert_eq!(last.gpus[0].temperatures.samples, *usage);
        assert_eq!(last.gpus[0].temperatures.end, 4);
        assert_eq!(last.gpus[0].power, last.gpus[0].temperatures);
    }

    /// Run it with `--ignored --nocapture` to see what this machine reports, and how long it takes.
    #[test]
    #[ignore = "depends on the machine"]
    fn shows_this_machine() {
        let mut collector = GpuCollector::new();
        for _ in 0..4 {
            let start = Instant::now();
            let snapshot = collector.collect();
            println!("{:?}: {snapshot:#?}", start.elapsed());
            println!("{:#?}", collector.load_failures());
            std::thread::sleep(collector.interval());
        }
    }
}
