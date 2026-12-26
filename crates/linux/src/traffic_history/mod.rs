//! How much went through the network over the past months. Linux does not keep count of it, but the
//! program vnStat does if it is installed, also while this app is not running.

mod keeper;
mod setup;
mod vnstat;

use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use jiff::ZonedDateTime;
use monitor_core::{
    AdapterTraffic, Collector, Failure, FailureLog, KeeperStatus, LoadFailure,
    TrafficHistorySnapshot, TrafficKeeper, TrafficSpan,
};

use keeper::KeeperStatusAdapter;
use vnstat::Counted;

/// vnStat itself only saves every five minutes, unless it is configured otherwise.
const READ_EVERY: Duration = Duration::from_secs(60);
/// While it does not run, to notice soon after the user has done something about it.
const LOOK_EVERY: Duration = Duration::from_secs(5);

const ADAPTERS: &str = "/sys/class/net";

pub struct TrafficHistoryCollector {
    status: KeeperStatus,
    /// What vnStat last said, and when.
    counted: Vec<Counted>,
    read: Option<Instant>,
    failures: FailureLog,
}

impl TrafficHistoryCollector {
    pub fn new() -> Self {
        Self {
            status: KeeperStatus::NotInstalled,
            counted: Vec::new(),
            read: None,
            failures: FailureLog::default(),
        }
    }

    fn read(&mut self, program: &Path, now: Instant) {
        self.failures.clear();
        self.read = Some(now);
        let counted = vnstat::read(program);
        // Before it has ever run, there is nothing to read.
        self.counted = if self.status == KeeperStatus::Running {
            let source = program.display().to_string();
            self.failures.load("Traffic history", source, counted)
        } else {
            counted.ok()
        }
        .unwrap_or_default();
    }
}

impl Default for TrafficHistoryCollector {
    fn default() -> Self {
        Self::new()
    }
}

impl LoadFailure for TrafficHistoryCollector {
    fn load_failures(&self) -> Vec<Failure> {
        self.failures.failures().to_vec()
    }
}

impl Collector for TrafficHistoryCollector {
    type Output = TrafficHistorySnapshot;

    fn interval(&self) -> Duration {
        match self.status {
            KeeperStatus::Running => READ_EVERY,
            KeeperStatus::NotInstalled | KeeperStatus::Stopped => LOOK_EVERY,
        }
    }

    fn collect(&mut self) -> TrafficHistorySnapshot {
        let now = Instant::now();
        let program = keeper::find_program();
        self.status = KeeperStatusAdapter {
            is_installed: program.is_some(),
            is_daemon_running: keeper::is_daemon_running(Path::new("/proc")),
        }
        .status();
        match program {
            Some(program) => {
                let is_old = |read| now.duration_since(read) >= READ_EVERY;
                // Nothing changes while it does not run, except by hand.
                if self.status == KeeperStatus::Running || self.read.is_none_or(is_old) {
                    self.read(&program, now);
                }
            }
            None => *self = Self::new(),
        }
        let existing = existing_adapters();
        let counted = self.counted.iter();
        TrafficHistorySnapshot {
            keeper: Some(TrafficKeeper {
                name: "vnStat".into(),
                status: self.status,
                updated: counted.clone().filter_map(|it| it.updated).max(),
                setup: setup::commands(self.status),
            }),
            // It never forgets one, not even those of containers that are long gone.
            adapters: counted
                .filter(|counted| existing.contains(&counted.name))
                .map(|counted| periods(counted, &ZonedDateTime::now()))
                .collect(),
        }
    }
}

fn existing_adapters() -> HashSet<String> {
    // The collector of the adapters reports it if this fails.
    let entries = fs::read_dir(ADAPTERS).into_iter().flatten().flatten();
    let names = entries.filter_map(|entry| entry.file_name().into_string().ok());
    names.collect()
}

fn periods(counted: &Counted, now: &ZonedDateTime) -> AdapterTraffic {
    let periods = |span: TrafficSpan| {
        let rows = counted.rows(span);
        span.periods(now, |start| rows.get(&start).copied())
    };
    AdapterTraffic {
        name: counted.name.clone(),
        since: counted.since,
        hours: periods(TrafficSpan::Hours),
        days: periods(TrafficSpan::Days),
        months: periods(TrafficSpan::Months),
    }
}

/// Where a program is, if it is installed. Apps that are not started from a terminal may lack some
/// of the usual folders.
fn find_in_path(program: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let folders = std::env::split_paths(&path)
        .chain(["/usr/bin", "/usr/local/bin", "/usr/sbin"].map(PathBuf::from));
    let mut files = folders.map(|folder| folder.join(program));
    files.find(|file| file.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Run it with `--ignored --nocapture` to see what this machine reports, and how long it takes.
    #[test]
    #[ignore = "depends on the machine"]
    fn shows_this_machine() {
        let mut collector = TrafficHistoryCollector::new();
        for _ in 0..2 {
            let start = Instant::now();
            let snapshot = collector.collect();
            println!("{:?}", start.elapsed());
            println!("{:#?}", snapshot.keeper);
            for adapter in snapshot.adapters {
                println!("{} since {:?}", adapter.name, adapter.since);
                for span in TrafficSpan::ALL {
                    let periods = adapter.periods(span).iter();
                    let known: Vec<_> = periods.filter(|it| it.traffic.is_some()).collect();
                    println!("  {span:?}: {known:?}");
                }
            }
            println!("{:#?}", collector.load_failures());
        }
    }
}
