use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use monitor_core::{
    Cadence, Collector, CompressedMemory, Failure, FailureCause, FailureLog, LoadFailure,
    MemoryDetails, MemoryHistory, MemoryInfo, MemorySnapshot, SensorHistory, Step,
};

use crate::{
    memory_activity::{self, Counters, RateMeter},
    memory_hardware,
    power::MemoryPower,
    pressure,
    process::load_page_size,
    sysfs,
};

const USAGE: &str = "/proc/meminfo";

const INTERVAL: Duration = Duration::from_secs(1);

/// RAM and swap usage, with a minute of history, what the memory is used for, and what it is.
pub struct MemoryCollector {
    /// Only to notice pauses: most of it needs no earlier sample, so there is no warm-up.
    cadence: Cadence,
    /// Discovered on the first sample, so on the collector's thread and only if anyone subscribes.
    info: Option<Arc<MemoryInfo>>,
    rates: RateMeter,
    latest: MemorySnapshot,
    history: MemoryHistory,
    /// Opened on the first sample too.
    power_meter: Option<MemoryPower>,
    power: SensorHistory<MemoryInfo>,
    /// Of what is read only once.
    lasting_failures: FailureLog,
    failures: FailureLog,
}

impl MemoryCollector {
    pub fn new() -> Self {
        let mut lasting_failures = FailureLog::default();
        Self {
            cadence: Cadence::new(INTERVAL),
            info: None,
            rates: RateMeter::new(load_page_size(&mut lasting_failures)),
            latest: MemorySnapshot::default(),
            history: MemoryHistory::default(),
            power_meter: None,
            power: SensorHistory::default(),
            lasting_failures,
            failures: FailureLog::default(),
        }
    }

    fn sample(&mut self, step: Step, snapshot: Option<MemorySnapshot>) -> MemorySnapshot {
        if step == Step::Baseline {
            self.history.mark_gap();
            self.power.mark_gap();
        }
        if let Some(snapshot) = snapshot {
            self.latest = snapshot;
            if let (Step::Baseline | Step::Delta, Some(measured)) = (step, self.latest.measured()) {
                self.history.push(measured);
                self.power.push(self.latest.measured_power());
            }
        }
        let mut snapshot = MemorySnapshot {
            history: self.history.metrics(),
            history_end: self.history.end(),
            ..self.latest.clone()
        };
        snapshot.set_power(&self.power);
        snapshot
    }
}

impl Default for MemoryCollector {
    fn default() -> Self {
        Self::new()
    }
}

impl LoadFailure for MemoryCollector {
    fn load_failures(&self) -> Vec<Failure> {
        [&self.lasting_failures, &self.failures]
            .into_iter()
            .flat_map(FailureLog::failures)
            .cloned()
            .collect()
    }
}

impl Collector for MemoryCollector {
    type Output = MemorySnapshot;

    fn interval(&self) -> Duration {
        INTERVAL
    }

    fn collect(&mut self) -> MemorySnapshot {
        let now = Instant::now();
        let step = self.cadence.step(now);
        self.failures.clear();
        let failures = &mut self.failures;
        let counters = failures.load(
            "Hard faults and swapping",
            memory_activity::COUNTERS,
            Counters::read(),
        );
        let rates = self.rates.sample(step, now, counters);
        let info = self
            .info
            .get_or_insert_with(|| memory_hardware::discover(&mut self.lasting_failures).into())
            .clone();
        let power = self.power_meter.get_or_insert_with(MemoryPower::open);
        let power_watts = power.sample(step, now, failures);
        let pressure = failures.load(
            "Waiting for memory",
            pressure::MEMORY,
            pressure::read(pressure::MEMORY),
        );
        let zram = failures
            .load(
                "Compressed swap (zram)",
                memory_activity::BLOCK_DEVICES,
                memory_activity::read_zram(),
            )
            .flatten();
        let snapshot = failures
            .load("Usage", USAGE, sysfs::read(USAGE))
            .and_then(|text| parse(&text, failures))
            .map(|usage| MemorySnapshot {
                info,
                pressure,
                // Both may be in use, though that is unusual.
                compressed: match (usage.compressed, zram) {
                    (Some(zswap), Some(zram)) => Some(CompressedMemory {
                        original: zswap.original + zram.original,
                        stored: zswap.stored + zram.stored,
                    }),
                    (zswap, zram) => zswap.or(zram),
                },
                rates,
                power_watts,
                ..usage
            });
        self.sample(step, snapshot)
    }
}

fn parse(text: &str, failures: &mut FailureLog) -> Option<MemorySnapshot> {
    let read = |name: &str| -> Result<u64, FailureCause> {
        let value = text
            .lines()
            .find_map(|line| line.strip_prefix(name)?.strip_prefix(':'))
            .ok_or(FailureCause::Missing)?;
        let number = value.split_ascii_whitespace().next();
        let kib: Option<u64> = number.and_then(|number| number.parse().ok());
        Ok(kib.ok_or(FailureCause::Malformed)? * 1024)
    };
    let mut load = |what: &'static str, name: &str| {
        read(name)
            .map_err(|cause| failures.add(what, format!("{USAGE}: {name}"), cause))
            .ok()
    };
    let total = load("Total", "MemTotal");
    let available = load("Available", "MemAvailable");
    let cached = load("Cached", "Cached");
    let swap_total = load("Swap", "SwapTotal");
    let swap_free = load("Free swap", "SwapFree");
    // They are only shown together, so the first one that is missing tells enough.
    let mut details = || {
        let mut bytes = |name| load("Details", name);
        Some(MemoryDetails {
            free: bytes("MemFree")?,
            committed: bytes("Committed_AS")?,
            commit_limit: bytes("CommitLimit")?,
            active: bytes("Active")?,
            inactive: bytes("Inactive")?,
            anonymous: bytes("AnonPages")?,
            mapped: bytes("Mapped")?,
            shared: bytes("Shmem")?,
            buffers: bytes("Buffers")?,
            slab_reclaimable: bytes("SReclaimable")?,
            slab_unreclaimable: bytes("SUnreclaim")?,
            page_tables: bytes("PageTables")?,
            kernel_stacks: bytes("KernelStack")?,
            dirty: bytes("Dirty")? + bytes("Writeback")?,
        })
    };
    let details = details();
    let compressed = read("Zswapped").and_then(|original| Ok((original, read("Zswap")?)));
    let compressed = match compressed {
        // A kernel built without zswap compresses nothing with it.
        Err(FailureCause::Missing) => None,
        compressed => failures.load("Compressed swap (zswap)", USAGE, compressed),
    };
    Some(MemorySnapshot {
        total: total?,
        available: available?,
        cached: cached.unwrap_or_default(),
        swap_total: swap_total.unwrap_or_default(),
        swap_free: swap_free.unwrap_or_default(),
        details,
        // Reported as zero while zswap is off.
        compressed: compressed
            .filter(|(original, _)| *original > 0)
            .map(|(original, stored)| CompressedMemory { original, stored }),
        ..Default::default()
    })
}

#[cfg(test)]
mod tests {
    use monitor_core::MemoryMetric;

    use super::*;

    fn parse(text: &str) -> Option<MemorySnapshot> {
        super::parse(text, &mut FailureLog::default())
    }

    #[test]
    fn says_what_is_missing() {
        let mut log = FailureLog::default();
        super::parse(
            "MemTotal: 9 kB\nMemAvailable: x kB\nCached: 1 kB\nSwapTotal: 0 kB\n\
             SwapFree: 0 kB\nMemFree: 1 kB\n",
            &mut log,
        );
        let found: Vec<_> = log
            .failures()
            .iter()
            .map(|failure| (&*failure.what, &*failure.source, &failure.cause))
            .collect();
        let expected = [
            (
                "Available",
                "/proc/meminfo: MemAvailable",
                &FailureCause::Malformed,
            ),
            (
                "Details",
                "/proc/meminfo: Committed_AS",
                &FailureCause::Missing,
            ),
        ];
        assert_eq!(found, expected);
    }

    #[test]
    fn parses_ram_and_swap() {
        let snapshot = parse(
            "MemTotal:       16000 kB\nMemFree:         1000 kB\nMemAvailable:    6000 kB\n\
             Cached:          4000 kB\nSwapCached:       999 kB\nSwapTotal:       8000 kB\n\
             SwapFree:        7000 kB\nHugePages_Total:       0\n",
        )
        .unwrap();
        assert_eq!(snapshot.used(), 10_000 * 1024);
        assert_eq!(snapshot.cached, 4000 * 1024);
        assert_eq!(snapshot.swap_used(), 1000 * 1024);
        assert_eq!(snapshot.details, None, "it lacks most of them");
    }

    #[test]
    fn parses_the_details() {
        let details = parse(
            "MemTotal: 100 kB\nMemFree: 1 kB\nMemAvailable: 50 kB\nBuffers: 2 kB\nCached: 3 kB\n\
             Active: 4 kB\nInactive: 5 kB\nActive(anon): 90 kB\nInactive(anon): 91 kB\n\
             Dirty: 6 kB\nWriteback: 7 kB\nAnonPages: 8 kB\nMapped: 9 kB\nShmem: 10 kB\n\
             Slab: 92 kB\nSReclaimable: 11 kB\nSUnreclaim: 12 kB\nKernelStack: 13 kB\n\
             PageTables: 14 kB\nWritebackTmp: 93 kB\nCommitLimit: 15 kB\nCommitted_AS: 16 kB\n",
        )
        .unwrap()
        .details
        .unwrap();
        let expected = MemoryDetails {
            free: 1024,
            committed: 16 * 1024,
            commit_limit: 15 * 1024,
            active: 4 * 1024,
            inactive: 5 * 1024,
            anonymous: 8 * 1024,
            mapped: 9 * 1024,
            shared: 10 * 1024,
            buffers: 2 * 1024,
            slab_reclaimable: 11 * 1024,
            slab_unreclaimable: 12 * 1024,
            page_tables: 14 * 1024,
            kernel_stacks: 13 * 1024,
            dirty: 13 * 1024,
        };
        assert_eq!(details, expected);
    }

    #[test]
    fn parses_zswap_only_while_it_holds_something() {
        let compressed = |original: u64| {
            let text = format!(
                "MemTotal: 9 kB\nMemAvailable: 5 kB\nZswap: 1 kB\nZswapped: {original} kB\n"
            );
            parse(&text).unwrap().compressed
        };
        let expected = CompressedMemory {
            original: 3 * 1024,
            stored: 1024,
        };
        assert_eq!(compressed(3), Some(expected));
        assert_eq!(compressed(0), None);
    }

    #[test]
    fn requires_total_and_available() {
        assert_eq!(parse("MemTotal: 16000 kB\n"), None);
        assert_eq!(parse(""), None);
    }

    #[test]
    fn a_pause_leaves_a_gap_in_the_history() {
        let used = |used: u64| {
            Some(MemorySnapshot {
                total: 100,
                available: 100 - used,
                ..Default::default()
            })
        };
        let mut memory = MemoryCollector::new();
        memory.sample(Step::Baseline, used(10));
        memory.sample(Step::Delta, used(20));
        memory.sample(Step::TooSoon, used(25));
        let resumed = memory.sample(Step::Baseline, used(30));
        let ram = resumed.history.get(MemoryMetric::Ram).unwrap();
        assert_eq!(**ram, [Some(10.), Some(20.), None, Some(30.)]);
        assert_eq!(resumed.history_end, 4);
    }
}
