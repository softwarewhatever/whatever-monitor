//! What the kernel does to make memory last: compressing it, swapping it, and making programs wait.

use std::{fs, time::Instant};

use monitor_core::{CompressedMemory, FailureCause, MemoryRates, Step};

use crate::sysfs;

pub(crate) const BLOCK_DEVICES: &str = "/sys/block";
pub(crate) const COUNTERS: &str = "/proc/vmstat";

/// Memory compressed by zram. `None` if there is no such device.
pub(crate) fn read_zram() -> Result<Option<CompressedMemory>, FailureCause> {
    let mut sum: Option<CompressedMemory> = None;
    for device in fs::read_dir(BLOCK_DEVICES)? {
        let device = device?;
        if !device.file_name().as_encoded_bytes().starts_with(b"zram") {
            continue;
        }
        let text = match sysfs::read(device.path().join("mm_stat")) {
            // It was removed in the meantime.
            Err(FailureCause::Missing) => continue,
            text => text?,
        };
        let device = parse_zram(&text).ok_or(FailureCause::Malformed)?;
        let sum = sum.get_or_insert(CompressedMemory {
            original: 0,
            stored: 0,
        });
        sum.original += device.original;
        sum.stored += device.stored;
    }
    Ok(sum)
}

/// Fields: original size, compressed size, and memory taken with overhead, all in bytes, then more.
fn parse_zram(text: &str) -> Option<CompressedMemory> {
    let mut fields = text.split_ascii_whitespace().map(str::parse);
    Some(CompressedMemory {
        original: fields.next()?.ok()?,
        stored: fields.nth(1)?.ok()?,
    })
}

/// Events since boot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Counters {
    hard_faults: u64,
    pages_in: u64,
    pages_out: u64,
}

impl Counters {
    pub(crate) fn read() -> Result<Self, FailureCause> {
        Self::parse(&sysfs::read(COUNTERS)?)
    }

    fn parse(text: &str) -> Result<Self, FailureCause> {
        let count = |name: &str| {
            let mut lines = text.lines().filter_map(|line| line.split_once(' '));
            let (_, value) = lines
                .find(|(key, _)| *key == name)
                .ok_or(FailureCause::Missing)?;
            value.trim().parse().map_err(|_| FailureCause::Malformed)
        };
        Ok(Self {
            hard_faults: count("pgmajfault")?,
            pages_in: count("pswpin")?,
            pages_out: count("pswpout")?,
        })
    }
}

/// Turns [`Counters`] into rates.
pub(crate) struct RateMeter {
    page_size: u64,
    previous: Option<(Instant, Counters)>,
    rates: Option<MemoryRates>,
}

impl RateMeter {
    pub(crate) fn new(page_size: u64) -> Self {
        Self {
            page_size,
            previous: None,
            rates: None,
        }
    }

    pub(crate) fn sample(
        &mut self,
        step: Step,
        now: Instant,
        counters: Option<Counters>,
    ) -> Option<MemoryRates> {
        if step == Step::TooSoon {
            return self.rates;
        }
        let previous = self.previous.take().filter(|_| step == Step::Delta);
        self.rates = previous.zip(counters).map(|((then, before), after)| {
            let seconds = now.duration_since(then).as_secs_f64();
            let rate = |before: u64, after: u64, size: u64| {
                (after.saturating_sub(before) as f64 * size as f64 / seconds).round() as u64
            };
            MemoryRates {
                hard_faults: rate(before.hard_faults, after.hard_faults, 1),
                swapped_in: rate(before.pages_in, after.pages_in, self.page_size),
                swapped_out: rate(before.pages_out, after.pages_out, self.page_size),
            }
        });
        self.previous = counters.map(|counters| (now, counters));
        self.rates
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn parses_zram() {
        let expected = CompressedMemory {
            original: 8000,
            stored: 3500,
        };
        assert_eq!(
            parse_zram("  8000 3000  3500 0 9 9 9 9 9\n"),
            Some(expected)
        );
        assert_eq!(parse_zram("8000 3000"), None);
    }

    #[test]
    fn measures_rates_between_samples() {
        let start = Instant::now();
        let at = |seconds| start + Duration::from_secs(seconds);
        let counters = |hard_faults: u64, pages_in: u64, pages_out: u64| {
            Counters::parse(&format!(
                "pgmajfault_other 7\npswpin {pages_in}\npswpout {pages_out}\n\
                 pgmajfault {hard_faults}\n"
            ))
            .ok()
        };
        let mut meter = RateMeter::new(4096);

        assert_eq!(meter.sample(Step::Baseline, at(0), counters(5, 5, 5)), None);
        let rates = meter.sample(Step::Delta, at(2), counters(25, 9, 5));
        let expected = MemoryRates {
            hard_faults: 10,
            swapped_in: 2 * 4096,
            swapped_out: 0,
        };
        assert_eq!(rates, Some(expected));
        // Kept until there is a new measurement, and dropped after a pause.
        assert_eq!(
            meter.sample(Step::TooSoon, at(2), counters(99, 9, 9)),
            rates
        );
        assert_eq!(
            meter.sample(Step::Baseline, at(60), counters(99, 9, 9)),
            None
        );
        assert_eq!(meter.sample(Step::Delta, at(61), None), None);
        assert_eq!(meter.sample(Step::Delta, at(62), counters(99, 9, 9)), None);
    }
}
