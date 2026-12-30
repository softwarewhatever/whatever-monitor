use std::time::{Duration, Instant};

use monitor_core::{
    Cadence, Collector, CoreUsage, CpuHistory, CpuInfo, CpuSensors, CpuSnapshot, CpuUsage, Failure,
    FailureLog, LoadFailure, SensorHistory, SensorSamples, Step,
};

use crate::{
    hardware::Hardware,
    power::CpuPower,
    sleep::{DeepSleepAdapter, LightSleep},
    stat::{self, SystemTimes},
};

/// What usage and sleep are computed from, by comparing two of them.
struct Counters {
    times: SystemTimes,
    /// By logical core id. A core that does not report it is missing.
    light_sleep: Vec<(u32, LightSleep)>,
}

/// Total and per-core CPU usage with a minute of history, plus the CPU's description and sensors.
pub struct CpuCollector {
    cadence: Cadence,
    /// Discovered on the first sample, so on the collector's thread and only if anyone subscribes.
    hardware: Option<Hardware>,
    previous: Option<Counters>,
    usage: Option<CpuUsage>,
    history: CpuHistory,
    temperatures: SensorHistory<CpuInfo>,
    /// Also opened on the first sample.
    power_meter: Option<CpuPower>,
    power_watts: Option<f32>,
    power: SensorHistory<CpuInfo>,
    failures: FailureLog,
}

impl CpuCollector {
    pub fn new() -> Self {
        Self {
            cadence: Cadence::new(Duration::from_secs(1)),
            hardware: None,
            previous: None,
            usage: None,
            history: CpuHistory::default(),
            temperatures: SensorHistory::default(),
            power_meter: None,
            power_watts: None,
            power: SensorHistory::default(),
            failures: FailureLog::default(),
        }
    }

    fn sample(&mut self, step: Step, counters: Option<Counters>) -> CpuSnapshot {
        match step {
            Step::TooSoon => {}
            Step::Baseline => {
                self.usage = None;
                self.history.mark_gap();
                self.previous = counters;
            }
            Step::Delta => {
                self.usage = counters
                    .as_ref()
                    .zip(self.previous.as_ref())
                    .and_then(|(now, before)| usage_between(before, now));
                match &self.usage {
                    Some(usage) => self.history.push(usage.clone()),
                    None => self.history.mark_gap(),
                }
                self.previous = counters;
            }
        }
        let hardware = self.hardware.get_or_insert_with(Hardware::discover);
        let mut snapshot = CpuSnapshot {
            info: hardware.info.clone(),
            sensors: CpuSensors {
                power_watts: self.power_watts,
                ..hardware.read_sensors(&mut self.failures)
            },
            usage: self.usage.clone(),
            history: self.history.total(),
            core_history: self.history.cores(),
            history_end: self.history.end(),
            temperatures: SensorSamples::default(),
            power: SensorSamples::default(),
        };
        match step {
            Step::TooSoon => {}
            // Together with the usage, so that their charts line up.
            Step::Delta if snapshot.usage.is_some() => {
                self.temperatures.push(snapshot.measured_temperatures());
                self.power.push(snapshot.measured_power());
            }
            Step::Baseline | Step::Delta => {
                self.temperatures.mark_gap();
                self.power.mark_gap();
            }
        }
        snapshot.set_temperatures(&self.temperatures);
        snapshot.set_power(&self.power);
        snapshot
    }
}

impl Default for CpuCollector {
    fn default() -> Self {
        Self::new()
    }
}

impl LoadFailure for CpuCollector {
    fn load_failures(&self) -> Vec<Failure> {
        let hardware = self.hardware.iter();
        hardware
            .flat_map(|hardware| hardware.failures.failures())
            .chain(self.failures.failures())
            .cloned()
            .collect()
    }
}

impl Collector for CpuCollector {
    type Output = CpuSnapshot;

    fn interval(&self) -> Duration {
        self.cadence.interval()
    }

    fn collect(&mut self) -> CpuSnapshot {
        let now = Instant::now();
        let step = self.cadence.step(now);
        self.failures.clear();
        let power = self.power_meter.get_or_insert_with(CpuPower::open);
        self.power_watts = power.sample(step, now, &mut self.failures);
        // Before the times are read, since those of the idle states must follow at once.
        let hardware = self.hardware.get_or_insert_with(Hardware::discover);
        let times = self.failures.load("Usage", stat::PATH, stat::read());
        let counters = times.map(|times| {
            hardware.follow(times.cores.iter().map(|(id, _)| *id));
            Counters {
                light_sleep: hardware.read_light_sleep(&mut self.failures),
                times,
            }
        });
        self.sample(step, counters)
    }
}

fn find<T: Copy>(cores: &[(u32, T)], id: u32) -> Option<T> {
    let (_, value) = cores.iter().find(|(other, _)| *other == id)?;
    Some(*value)
}

/// `None` if no time was counted between them.
fn usage_between(before: &Counters, now: &Counters) -> Option<CpuUsage> {
    let cores = now.times.cores.iter().map(|&(id, times)| {
        // A core that just came online has no earlier sample, so nothing is known about it yet.
        let previous = find(&before.times.cores, id);
        let asleep = || {
            let (elapsed, idle) = times.elapsed_and_idle_since(previous?);
            let light = find(&now.light_sleep, id)?;
            let previous_light = find(&before.light_sleep, id)?;
            DeepSleepAdapter {
                elapsed,
                idle,
                light_sleep: light.time.saturating_sub(previous_light.time),
                can_sleep_deeply: light.can_sleep_deeply,
            }
            .percent()
        };
        CoreUsage {
            id,
            usage: previous.and_then(|previous| times.usage_since(previous)),
            asleep: asleep(),
        }
    });
    Some(CpuUsage {
        total: now.times.all.usage_since(before.times.all)?,
        cores: cores.collect(),
    })
}

#[cfg(test)]
mod tests {
    use std::{sync::Arc, time::Duration};

    use super::*;

    fn counters(stat: &str, light_sleep: Vec<(u32, LightSleep)>) -> Option<Counters> {
        let times = stat::parse(stat)?;
        Some(Counters { times, light_sleep })
    }

    fn times(busy: u64, idle: u64) -> Option<Counters> {
        // Core 1 does all the work.
        let stat = format!(
            "cpu  {busy} 0 0 {idle}\ncpu0 0 0 0 {}\ncpu1 {busy} 0 0 {}\n",
            idle / 2,
            idle / 2
        );
        counters(&stat, Vec::new())
    }

    fn core(id: u32, usage: Option<f32>, asleep: Option<u8>) -> CoreUsage {
        CoreUsage { id, usage, asleep }
    }

    #[test]
    fn a_core_that_just_came_online_has_no_usage_yet() {
        let mut cpu = CpuCollector::new();
        cpu.sample(
            Step::Baseline,
            counters("cpu  0 0 0 0\ncpu0 0 0 0 0\n", vec![]),
        );
        let both = |ticks: u64| {
            let stat = format!("cpu  0 0 0 {ticks}\ncpu0 0 0 0 {ticks}\ncpu1 0 0 0 {ticks}\n");
            counters(&stat, vec![])
        };
        let usage = cpu.sample(Step::Delta, both(100)).usage.unwrap();
        assert_eq!(usage.cores, [core(0, Some(0.), None), core(1, None, None)]);
        let next = cpu.sample(Step::Delta, both(200));
        assert_eq!(next.usage.unwrap().cores[1], core(1, Some(0.), None));
        assert_eq!(*next.core_history[1].samples, [None, Some(0.)]);
    }

    #[test]
    fn without_a_tick_there_is_no_usage() {
        let mut cpu = CpuCollector::new();
        cpu.sample(Step::Baseline, times(100, 1000));
        cpu.sample(Step::Delta, times(150, 1150));
        assert_eq!(cpu.sample(Step::Delta, times(150, 1150)).usage, None);
    }

    #[test]
    fn tells_a_core_asleep_from_one_that_is_only_idle() {
        let mut cpu = CpuCollector::new();
        let sample = |ticks: u64, light_millis: u64| {
            let stat = format!("cpu  0 0 0 {ticks}\ncpu0 0 0 0 {ticks}\ncpu1 0 0 0 {ticks}\n");
            let light = |millis| LightSleep {
                time: Duration::from_millis(millis),
                can_sleep_deeply: true,
            };
            counters(&stat, vec![(0, light(0)), (1, light(light_millis))])
        };
        cpu.sample(Step::Baseline, sample(0, 0));
        let usage = cpu.sample(Step::Delta, sample(100, 1000)).usage.unwrap();
        assert_eq!(usage.cores[0], core(0, Some(0.), Some(100)));
        assert_eq!(usage.cores[1], core(1, Some(0.), Some(0)));
        assert!(usage.cores[0].is_asleep() && !usage.cores[1].is_asleep());
    }

    #[test]
    fn computes_total_and_per_core_usage() {
        let mut cpu = CpuCollector::new();
        assert_eq!(cpu.sample(Step::Baseline, times(100, 1000)).usage, None);

        let usage = cpu.sample(Step::Delta, times(150, 1150)).usage.unwrap();
        assert_eq!(usage.total, 25.);
        assert_eq!(usage.cores[0], core(0, Some(0.), None));
        assert_eq!(usage.cores[1], core(1, Some(40.), None));
    }

    #[test]
    fn a_pause_leaves_one_gap_and_resets_usage() {
        let mut cpu = CpuCollector::new();
        cpu.sample(Step::Baseline, times(0, 0));
        cpu.sample(Step::Delta, times(50, 50));
        let resumed = cpu.sample(Step::Baseline, times(5000, 5000));
        assert_eq!(resumed.usage, None);
        let next = cpu.sample(Step::Delta, times(5000, 5100));
        assert_eq!(*next.history, [Some(50.), None, Some(0.)]);
        let busy_core = &next.core_history[1].samples;
        assert!((busy_core[0].unwrap() - 66.7).abs() < 0.1, "50 of 75 ticks");
        assert_eq!(busy_core[1..], [None, Some(0.)]);
    }

    #[test]
    fn the_temperatures_share_the_slots_of_the_usage() {
        let mut cpu = CpuCollector::new();
        let steps = [
            (Step::Baseline, 0),
            (Step::Delta, 100),
            (Step::Baseline, 200),
            (Step::Delta, 300),
            // No tick passed, which is a gap too.
            (Step::Delta, 300),
            (Step::Delta, 400),
        ];
        for (step, idle) in steps {
            cpu.power_watts = Some(idle as f32);
            cpu.sample(step, times(0, idle));
        }
        let last = cpu.sample(Step::TooSoon, times(0, 400));
        assert_eq!(*last.history, [Some(0.), None, Some(0.), None, Some(0.)]);
        // Whether or not this machine has a sensor.
        assert_eq!(last.temperatures.samples.len(), last.history.len());
        assert_eq!(last.temperatures.end, last.history_end);
        assert_eq!(last.temperatures.samples[1], None, "the pause");
        assert_eq!(last.temperatures.samples[3], None, "no tick");
        let power = [Some(100.), None, Some(300.), None, Some(400.)];
        assert_eq!(*last.power.samples, power);
    }

    #[test]
    fn a_sample_too_soon_repeats_the_previous_one() {
        let mut cpu = CpuCollector::new();
        cpu.sample(Step::Baseline, times(0, 0));
        let first = cpu.sample(Step::Delta, times(50, 50));
        let second = cpu.sample(Step::TooSoon, times(51, 50));
        assert_eq!(second.usage, first.usage);
        assert_eq!(second.history_end, first.history_end);
        assert!(Arc::ptr_eq(&second.info, &first.info), "read only once");
    }

    /// Run it with `--ignored --nocapture` to see what this machine reports, and how long it takes.
    #[test]
    #[ignore = "depends on the machine"]
    fn shows_this_machine() {
        let mut collector = CpuCollector::new();
        for _ in 0..4 {
            let start = Instant::now();
            let CpuSnapshot { sensors, power, .. } = collector.collect();
            println!("{:?}: {sensors:?} {power:?}", start.elapsed());
            println!("{:#?}", collector.load_failures());
            std::thread::sleep(collector.interval());
        }
    }
}
