//! How collectors of any platform tell samples apart that a delta can be computed between.

use std::time::{Duration, Instant};

/// How soon the second sample follows a baseline, so usage appears quickly.
const WARM_UP: Duration = Duration::from_millis(250);
/// Below this, too few clock ticks (10 ms each) have passed for a meaningful delta.
const MIN_DELTA: Duration = Duration::from_millis(100);

/// What a collector that measures deltas should do with the sample it is about to take.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// First sample, or first after a pause: a delta would average over the whole gap.
    Baseline,
    /// Compute usage against the previous sample.
    Delta,
    /// Too close to the previous sample: keep it, and the usage computed from it.
    TooSoon,
}

/// Decides how each sample relates to the previous one. Collectors are not told when they were
/// paused, so it is inferred from the time elapsed.
pub struct Cadence {
    interval: Duration,
    last: Option<Instant>,
    warming_up: bool,
}

impl Cadence {
    pub fn new(interval: Duration) -> Self {
        Self {
            interval,
            last: None,
            warming_up: false,
        }
    }

    pub fn interval(&self) -> Duration {
        if self.warming_up {
            WARM_UP.min(self.interval)
        } else {
            self.interval
        }
    }

    pub fn step(&mut self, now: Instant) -> Step {
        let step = match self.last.map(|last| now.duration_since(last)) {
            Some(elapsed) if elapsed < MIN_DELTA => return Step::TooSoon,
            Some(elapsed) if elapsed <= self.interval * 2 => Step::Delta,
            _ => Step::Baseline,
        };
        self.last = Some(now);
        self.warming_up = step == Step::Baseline;
        step
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_samples_by_elapsed_time() {
        let second = Duration::from_secs(1);
        let start = Instant::now();
        let mut cadence = Cadence::new(second);

        assert_eq!(cadence.step(start), Step::Baseline);
        assert_eq!(cadence.interval(), WARM_UP);

        let warm = start + WARM_UP;
        assert_eq!(cadence.step(warm), Step::Delta);
        assert_eq!(cadence.interval(), second);

        // A quick unsubscribe/resubscribe does not move the reference sample.
        assert_eq!(cadence.step(warm + Duration::from_millis(5)), Step::TooSoon);
        assert_eq!(cadence.step(warm + second), Step::Delta);

        assert_eq!(cadence.step(warm + second * 60), Step::Baseline);
        assert_eq!(cadence.interval(), WARM_UP);
    }
}
