//! What a disk has been doing, from the kernel's counters.

use std::time::Instant;

use monitor_core::{DiskActivity, DiskTraffic, FailureCause, Step};

/// The unit of the counters, whatever the size of the disk's own sectors.
pub(super) const SECTOR: u64 = 512;

/// Totals since the disk appeared. Times are in milliseconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Counters {
    reads: Requests,
    writes: Requests,
    /// How long there was anything to do.
    busy: u64,
    /// The time that all requests took, added up.
    queued: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Requests {
    count: u64,
    sectors: u64,
    time: u64,
}

impl Counters {
    /// Fields: requests, merged requests, sectors and time, for reads and then for writes; how many
    /// are in progress, busy time and queued time. Then more, which depend on the kernel.
    pub(super) fn parse(text: &str) -> Result<Self, FailureCause> {
        let fields: Result<Vec<u64>, _> = text.split_ascii_whitespace().map(str::parse).collect();
        let fields = fields.map_err(|_| FailureCause::Malformed)?;
        let &[
            reads,
            _,
            read_sectors,
            read_time,
            writes,
            _,
            written_sectors,
            write_time,
            _,
            busy,
            queued,
            ..,
        ] = fields.as_slice()
        else {
            return Err(FailureCause::Malformed);
        };
        Ok(Self {
            reads: Requests {
                count: reads,
                sectors: read_sectors,
                time: read_time,
            },
            writes: Requests {
                count: writes,
                sectors: written_sectors,
                time: write_time,
            },
            busy,
            queued,
        })
    }
}

/// Turns [`Counters`] into [`DiskActivity`].
#[derive(Default)]
pub(super) struct ActivityMeter {
    previous: Option<(Instant, Counters)>,
    activity: Option<DiskActivity>,
}

impl ActivityMeter {
    pub(super) fn sample(
        &mut self,
        step: Step,
        now: Instant,
        counters: Option<Counters>,
    ) -> Option<DiskActivity> {
        if step == Step::TooSoon {
            return self.activity;
        }
        let previous = self.previous.take().filter(|_| step == Step::Delta);
        self.activity = previous.zip(counters).map(|((then, before), after)| {
            activity_between(&before, &after, now.duration_since(then).as_secs_f64())
        });
        self.previous = counters.map(|counters| (now, counters));
        self.activity
    }
}

/// The times start again from zero after 49 days, hence the saturating arithmetic.
fn activity_between(before: &Counters, after: &Counters, seconds: f64) -> DiskActivity {
    let traffic = |before: Requests, after: Requests| {
        let count = after.count.saturating_sub(before.count) as f64;
        let bytes = after.sectors.saturating_sub(before.sectors) * SECTOR;
        let time = after.time.saturating_sub(before.time) as f64;
        DiskTraffic {
            bytes: (bytes as f64 / seconds).round() as u64,
            requests: (count / seconds) as f32,
            latency: (count > 0.).then_some((time / count) as f32),
        }
    };
    let milliseconds = seconds * 1000.;
    let busy = after.busy.saturating_sub(before.busy) as f64;
    let queued = after.queued.saturating_sub(before.queued) as f64;
    DiskActivity {
        busy: (busy / milliseconds * 100.).min(100.) as f32,
        reads: traffic(before.reads, after.reads),
        writes: traffic(before.writes, after.writes),
        queue: (queued / milliseconds) as f32,
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn measures_the_activity_between_samples() {
        let start = Instant::now();
        let at = |seconds| start + Duration::from_secs(seconds);
        let counters = |text: &str| Some(Counters::parse(text).unwrap());
        let first = counters("100 9 1000 50 200 9 2000 70 3 400 800 9 9 9 9 9 9");
        let second = counters("110 9 1040 55 200 9 2000 70 0 1400 1800 9 9 9 9 9 9");
        let mut meter = ActivityMeter::default();

        assert_eq!(meter.sample(Step::Baseline, at(0), first), None);
        let activity = meter.sample(Step::Delta, at(2), second);
        let expected = DiskActivity {
            busy: 50.,
            reads: DiskTraffic {
                bytes: 20 * 512,
                requests: 5.,
                latency: Some(0.5),
            },
            writes: DiskTraffic {
                bytes: 0,
                requests: 0.,
                latency: None,
            },
            queue: 0.5,
        };
        assert_eq!(activity, Some(expected));
        // Kept until there is a new measurement, and dropped after a pause.
        assert_eq!(meter.sample(Step::TooSoon, at(2), first), activity);
        assert_eq!(meter.sample(Step::Baseline, at(60), second), None);
        assert_eq!(meter.sample(Step::Delta, at(61), None), None);
        assert_eq!(meter.sample(Step::Delta, at(62), second), None);
    }

    #[test]
    fn rejects_malformed_counters() {
        assert_eq!(Counters::parse(""), Err(FailureCause::Malformed));
        assert_eq!(
            Counters::parse("1 2 3 4 5 6 7 8 9 10"),
            Err(FailureCause::Malformed)
        );
        assert_eq!(
            Counters::parse("1 2 3 4 5 6 7 8 9 10 x"),
            Err(FailureCause::Malformed)
        );
    }
}
