//! `/proc/stat`, shared by the CPU and process collectors.

use std::time::Duration;

use monitor_core::FailureCause;

use crate::sysfs;

pub(crate) const PATH: &str = "/proc/stat";

/// The kernel converts to this for programs, whatever it uses itself.
const TICK: Duration = Duration::from_millis(10);

/// Clock ticks since boot for one CPU, or for all of them together.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct CpuTimes {
    pub(crate) total: u64,
    pub(crate) idle: u64,
}

impl CpuTimes {
    /// The ticks since `previous`. The kernel's idle counters can step back slightly, hence the
    /// saturating arithmetic.
    fn since(self, previous: Self) -> Self {
        let total = self.total.saturating_sub(previous.total);
        Self {
            total,
            idle: self.idle.saturating_sub(previous.idle).min(total),
        }
    }

    /// Busy percentage since `previous`. `None` if no tick was counted: that is not being idle.
    pub(crate) fn usage_since(self, previous: Self) -> Option<f32> {
        let Self { total, idle } = self.since(previous);
        (total > 0).then(|| (total - idle) as f32 / total as f32 * 100.)
    }

    /// How long passed since `previous`, and how much of it was idle.
    pub(crate) fn elapsed_and_idle_since(self, previous: Self) -> (Duration, Duration) {
        let Self { total, idle } = self.since(previous);
        let time = |ticks: u64| Duration::from_millis(ticks * TICK.as_millis() as u64);
        (time(total), time(idle))
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct SystemTimes {
    pub(crate) all: CpuTimes,
    /// Per core, with its id: offline cores are missing from the file.
    pub(crate) cores: Vec<(u32, CpuTimes)>,
}

pub(crate) fn read() -> Result<SystemTimes, FailureCause> {
    parse(&sysfs::read(PATH)?).ok_or(FailureCause::Malformed)
}

pub(crate) fn parse(text: &str) -> Option<SystemTimes> {
    let mut all = None;
    let mut cores = Vec::new();
    for line in text.lines() {
        // The `cpu` lines always come first.
        let Some(rest) = line.strip_prefix("cpu") else {
            break;
        };
        let (id, fields) = rest.split_once(' ')?;
        let times = parse_times(fields)?;
        if id.is_empty() {
            all = Some(times);
        } else {
            cores.push((id.parse().ok()?, times));
        }
    }
    Some(SystemTimes { all: all?, cores })
}

/// Fields: user nice system idle iowait irq softirq steal guest guest_nice. The guest ones are
/// left out because user and nice already include them.
fn parse_times(fields: &str) -> Option<CpuTimes> {
    let mut times = CpuTimes::default();
    let mut count = 0;
    for (index, field) in fields.split_ascii_whitespace().take(8).enumerate() {
        let ticks: u64 = field.parse().ok()?;
        times.total += ticks;
        if matches!(index, 3 | 4) {
            times.idle += ticks;
        }
        count += 1;
    }
    (count >= 4).then_some(times)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = "\
cpu  100 10 50 800 40 5 5 10 60 5
cpu0 60 5 30 400 20 3 2 5 30 5
cpu2 40 5 20 400 20 2 3 5 30 0
intr 12345 0 0
ctxt 6789
";

    #[test]
    fn parses_totals_and_core_ids() {
        let times = parse(FIXTURE).unwrap();
        assert_eq!(
            times.all,
            CpuTimes {
                total: 1020,
                idle: 840
            }
        );
        let ids: Vec<_> = times.cores.iter().map(|(id, _)| *id).collect();
        assert_eq!(ids, [0, 2]);
        assert_eq!(times.cores[0].1.idle, 420);
    }

    #[test]
    fn rejects_malformed_input() {
        assert_eq!(parse(""), None);
        assert_eq!(parse("cpu  1 2 x 4\n"), None);
        assert_eq!(parse("cpu  1 2\n"), None);
    }

    #[test]
    fn computes_usage_from_deltas() {
        let before = CpuTimes {
            total: 1000,
            idle: 800,
        };
        let after = CpuTimes {
            total: 1200,
            idle: 950,
        };
        assert_eq!(after.usage_since(before), Some(25.));
        let (elapsed, idle) = after.elapsed_and_idle_since(before);
        assert_eq!(elapsed, Duration::from_secs(2));
        assert_eq!(idle, Duration::from_millis(1500));
        assert_eq!(before.usage_since(before), None, "nothing was measured");
        // Counters going backwards must not underflow.
        assert_eq!(before.usage_since(after), None);
    }
}
