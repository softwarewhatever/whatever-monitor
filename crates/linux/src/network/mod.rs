//! The network: its adapters, how much goes through each, and the folders mounted from it.

mod adapters;
mod addresses;
mod probe;
mod readings;
mod shares;

use std::{
    path::Path,
    time::{Duration, Instant},
};

use monitor_core::{
    Cadence, Collector, Failure, FailureCause, FailureLog, LoadFailure, NetworkAdapter,
    NetworkHistory, NetworkSnapshot, Step,
};

use crate::sysfs;
use adapters::Adapters;
use shares::Shares;

const MOUNTS: &str = "/proc/self/mountinfo";

/// Adapters and shares may come and go at any time. Keeps a minute of history.
pub struct NetworkCollector {
    cadence: Cadence,
    adapters: Adapters,
    shares: Shares,
    history: NetworkHistory,
    failures: FailureLog,
}

impl NetworkCollector {
    pub fn new() -> Self {
        Self {
            cadence: Cadence::new(Duration::from_secs(1)),
            adapters: Adapters::new(Path::new("/")),
            shares: Shares::default(),
            history: NetworkHistory::default(),
            failures: FailureLog::default(),
        }
    }
}

impl Default for NetworkCollector {
    fn default() -> Self {
        Self::new()
    }
}

impl LoadFailure for NetworkCollector {
    fn load_failures(&self) -> Vec<Failure> {
        let adapters = self.adapters.lasting_failures();
        adapters.chain(self.failures.failures()).cloned().collect()
    }
}

impl Collector for NetworkCollector {
    type Output = NetworkSnapshot;

    fn interval(&self) -> Duration {
        self.cadence.interval()
    }

    fn collect(&mut self) -> NetworkSnapshot {
        let now = Instant::now();
        let step = self.cadence.step(now);
        self.failures.clear();
        let failures = &mut self.failures;
        let mut adapters = self.adapters.sample(step, now, failures);
        let addresses = failures.load(
            "Addresses",
            "getifaddrs",
            addresses::read().map_err(FailureCause::from),
        );
        for (name, address) in addresses.into_iter().flatten() {
            let is_its = |adapter: &&mut NetworkAdapter| adapter.info.name == name;
            if let Some(adapter) = adapters.iter_mut().find(is_its) {
                adapter.addresses.push(address);
            }
        }
        for adapter in &mut adapters {
            // The ones people know first.
            adapter.addresses.sort();
        }
        let mounts = failures.load("Network folders", MOUNTS, sysfs::read(MOUNTS));
        let mut snapshot = NetworkSnapshot {
            adapters,
            shares: self
                .shares
                .sample(now, &mounts.unwrap_or_default(), failures),
            history_end: 0,
        };
        match step {
            Step::TooSoon => {}
            Step::Baseline => self.history.mark_gap(),
            Step::Delta => self.history.push(snapshot.measured()),
        }
        snapshot.set_history(&self.history);
        snapshot
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Run it with `--ignored --nocapture` to see what this machine reports, and how long it takes.
    #[test]
    #[ignore = "depends on the machine"]
    fn shows_this_machine() {
        let mut collector = NetworkCollector::new();
        for _ in 0..3 {
            let start = Instant::now();
            let snapshot = collector.collect();
            println!("{:?}: {snapshot:#?}", start.elapsed());
            println!("{:#?}", collector.load_failures());
            std::thread::sleep(collector.interval());
        }
    }
}
