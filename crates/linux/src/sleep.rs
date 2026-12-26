//! How long each core sleeps while it is idle, from the kernel's idle states.

use std::{fs, path::Path, time::Duration};

use monitor_core::FailureCause;

use crate::sysfs::{self, Attribute};

/// States that take at most this long to wake from are light: the core only halts, and hardly saves
/// power. It is what tells C1 and C1E from the ones that turn off parts of the core.
const LIGHT_LATENCY_MICROS: u64 = 10;

/// What one core's idle states report, without those of deep sleep: the kernel only counts a sleep
/// once it ends, and a deep one can outlast many samples.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LightSleep {
    /// Since boot.
    pub(crate) time: Duration,
    /// Whether any deep state exists and is not disabled.
    pub(crate) can_sleep_deeply: bool,
}

/// The files of one core's idle states, kept open to be read on every sample.
pub(crate) struct IdleStates {
    light_times: Vec<Attribute>,
    /// Of the deep states. Anyone can change them at any moment, with `cpupower` for example.
    disabled: Vec<Attribute>,
}

impl IdleStates {
    /// `folder` is the core's `cpuidle`.
    pub(crate) fn open(folder: &Path) -> Result<Self, FailureCause> {
        let mut states = Self {
            light_times: Vec::new(),
            disabled: Vec::new(),
        };
        for entry in fs::read_dir(folder)? {
            let entry = entry?;
            if !entry.file_name().to_string_lossy().starts_with("state") {
                continue;
            }
            let state = entry.path();
            let latency: u64 = sysfs::read(state.join("latency"))?
                .trim()
                .parse()
                .map_err(|_| FailureCause::Malformed)?;
            if latency <= LIGHT_LATENCY_MICROS {
                states.light_times.push(Attribute::open(state.join("time")));
            } else {
                states.disabled.push(Attribute::open(state.join("disable")));
            }
        }
        Ok(states)
    }

    pub(crate) fn read(&self) -> Result<LightSleep, FailureCause> {
        let mut micros = 0;
        for time in &self.light_times {
            micros += time.number()?;
        }
        let mut can_sleep_deeply = false;
        for disabled in &self.disabled {
            can_sleep_deeply |= disabled.number()? == 0;
        }
        Ok(LightSleep {
            time: Duration::from_micros(micros),
            can_sleep_deeply,
        })
    }
}

/// How long a core was in deep sleep between two samples. Being all the idle time that was not light
/// sleep, it includes a sleep that has not ended yet.
#[derive(Debug, Clone, Copy)]
pub(crate) struct DeepSleepAdapter {
    pub(crate) elapsed: Duration,
    pub(crate) idle: Duration,
    pub(crate) light_sleep: Duration,
    pub(crate) can_sleep_deeply: bool,
}

impl DeepSleepAdapter {
    /// `None` if no time passed.
    pub(crate) fn percent(self) -> Option<u8> {
        if self.elapsed.is_zero() {
            return None;
        }
        if !self.can_sleep_deeply {
            return Some(0);
        }
        let asleep = self.idle.saturating_sub(self.light_sleep);
        let percent = asleep.as_secs_f32() / self.elapsed.as_secs_f32() * 100.;
        Some(percent.round().min(100.) as u8)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sysfs::testing::write;

    #[test]
    fn deep_sleep_is_the_idle_time_that_was_not_light() {
        let second = Duration::from_secs(1);
        let core = DeepSleepAdapter {
            elapsed: second,
            idle: Duration::from_millis(900),
            light_sleep: Duration::from_millis(150),
            can_sleep_deeply: true,
        };
        assert_eq!(core.percent(), Some(75));
        let still_asleep = DeepSleepAdapter {
            idle: second,
            light_sleep: Duration::ZERO,
            ..core
        };
        assert_eq!(still_asleep.percent(), Some(100));
        // Ticks are coarser than the times of the idle states.
        let light_only = DeepSleepAdapter {
            light_sleep: Duration::from_millis(903),
            ..core
        };
        assert_eq!(light_only.percent(), Some(0));
        let disabled = DeepSleepAdapter {
            can_sleep_deeply: false,
            ..still_asleep
        };
        assert_eq!(disabled.percent(), Some(0));
        let no_time = DeepSleepAdapter {
            elapsed: Duration::ZERO,
            ..core
        };
        assert_eq!(no_time.percent(), None);
    }

    #[test]
    fn tells_light_states_from_deep_ones() {
        let folder = tempfile::tempdir().unwrap();
        let folder = folder.path();
        let state = |index: u32, latency: &str, time: &str, disable: &str| {
            let state = folder.join(format!("state{index}"));
            write(
                &state,
                &[("latency", latency), ("time", time), ("disable", disable)],
            );
        };
        state(0, "0", "5", "0");
        state(1, "1", "20", "0");
        state(2, "18", "300", "1");
        state(3, "350", "4000", "0");
        let states = IdleStates::open(folder).unwrap();
        let expected = LightSleep {
            time: Duration::from_micros(25),
            can_sleep_deeply: true,
        };
        assert_eq!(states.read(), Ok(expected));

        state(3, "350", "4000", "1");
        let expected = LightSleep {
            can_sleep_deeply: false,
            ..expected
        };
        assert_eq!(states.read(), Ok(expected));
    }

    #[test]
    fn says_why_there_are_no_idle_states() {
        let folder = tempfile::tempdir().unwrap();
        let missing = IdleStates::open(&folder.path().join("cpuidle"));
        assert_eq!(missing.err(), Some(FailureCause::Missing));
    }
}
