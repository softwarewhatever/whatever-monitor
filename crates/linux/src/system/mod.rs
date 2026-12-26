//! The machine as a whole: what it is, how long it has been on, and its displays and batteries.

mod batteries;
mod displays;
mod identity;

use std::{path::Path, sync::Arc, time::Duration};

use monitor_core::{
    Collector, Failure, FailureCause, FailureLog, LoadAverage, LoadFailure, SystemInfo,
    SystemSnapshot,
};

use crate::sysfs;

const SYS: &str = "/sys";
const UPTIME: &str = "/proc/uptime";
const LOAD: &str = "/proc/loadavg";

pub struct SystemCollector {
    /// Read on the first sample, so on the collector's thread and only if anyone subscribes.
    identity: Option<Identity>,
    failures: FailureLog,
}

struct Identity {
    info: Arc<SystemInfo>,
    failures: FailureLog,
}

impl SystemCollector {
    /// The kernel computes the load this often.
    const INTERVAL: Duration = Duration::from_secs(5);

    pub fn new() -> Self {
        Self {
            identity: None,
            failures: FailureLog::default(),
        }
    }
}

impl Default for SystemCollector {
    fn default() -> Self {
        Self::new()
    }
}

impl LoadFailure for SystemCollector {
    fn load_failures(&self) -> Vec<Failure> {
        let identity = self.identity.iter();
        identity
            .flat_map(|identity| identity.failures.failures())
            .chain(self.failures.failures())
            .cloned()
            .collect()
    }
}

impl Collector for SystemCollector {
    type Output = SystemSnapshot;

    fn interval(&self) -> Duration {
        Self::INTERVAL
    }

    fn collect(&mut self) -> SystemSnapshot {
        let identity = self.identity.get_or_insert_with(|| {
            let mut failures = FailureLog::default();
            let info = identity::read(Path::new("/"), &mut failures).into();
            Identity { info, failures }
        });
        self.failures.clear();
        let failures = &mut self.failures;
        let read = |path: &str| sysfs::read(path);
        let uptime = read(UPTIME).and_then(|text| parse_uptime(&text));
        let load = read(LOAD).and_then(|text| parse_load(&text));
        SystemSnapshot {
            info: identity.info.clone(),
            uptime: failures.load("Time on", UPTIME, uptime),
            load: failures.load("Load", LOAD, load),
            displays: displays::read(Path::new(SYS), failures),
            batteries: batteries::read(Path::new(SYS), failures),
        }
    }
}

/// "191078.94 2407504.36": how long it has been on, and how long all of its cores were idle.
fn parse_uptime(text: &str) -> Result<u64, FailureCause> {
    let seconds = text.split('.').next().map(str::parse);
    seconds.and_then(Result::ok).ok_or(FailureCause::Malformed)
}

/// "5.37 3.63 3.70 10/4824 201032"
fn parse_load(text: &str) -> Result<LoadAverage, FailureCause> {
    let mut averages = text.split(' ').map(|average| average.parse().ok());
    let mut next = || averages.next().flatten().ok_or(FailureCause::Malformed);
    Ok(LoadAverage {
        one: next()?,
        five: next()?,
        fifteen: next()?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_the_uptime_and_the_load() {
        assert_eq!(parse_uptime("191078.94 2407504.36\n"), Ok(191_078));
        assert_eq!(parse_uptime(""), Err(FailureCause::Malformed));
        let load = LoadAverage {
            one: 5.37,
            five: 3.63,
            fifteen: 3.7,
        };
        assert_eq!(parse_load("5.37 3.63 3.70 10/4824 201032\n"), Ok(load));
        assert_eq!(parse_load("5.37 3.63"), Err(FailureCause::Malformed));
    }

    /// Run it with `--ignored --nocapture` to see what this machine reports, and how long it takes.
    #[test]
    #[ignore = "depends on the machine"]
    fn shows_this_machine() {
        let mut collector = SystemCollector::new();
        for _ in 0..2 {
            let start = std::time::Instant::now();
            let snapshot = collector.collect();
            println!("{:?}: {snapshot:#?}", start.elapsed());
            println!("{:#?}", collector.load_failures());
        }
    }
}
