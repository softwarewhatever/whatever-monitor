//! How busy each engine of a graphics card is: 3D, copies, video and so on.
//!
//! No driver reports it for the whole card without root. But the kernel has a common format, for
//! every brand, in which drivers tell how long each process has kept each engine busy, in
//! `/proc/[pid]/fdinfo`. Adding those up gives the total, except for processes of other users.

use monitor_core::Step;
use std::{collections::HashMap, time::Instant};

use super::clients::Scan;

pub(super) const SOURCE: &str = "/proc/[pid]/fdinfo";

/// How busy the engines of every card were.
#[derive(Debug, Default)]
pub(super) struct Loads(HashMap<String, EngineLoads>);

impl Loads {
    /// A card that nobody uses is missing, and so is idle.
    pub(super) fn of(&self, card: &str) -> &EngineLoads {
        static IDLE: EngineLoads = EngineLoads(Vec::new());
        self.0.get(card).unwrap_or(&IDLE)
    }

    /// The load of the busiest engine of any card, since adding up engines that work at the same
    /// time could exceed 100.
    pub(super) fn busiest(&self) -> f32 {
        let loads = self.0.values().flat_map(|EngineLoads(loads)| loads);
        loads
            .fold(0., |max: f32, (_, load)| max.max(*load))
            .min(100.)
    }
}

/// In percent, by the driver's name for each engine.
#[derive(Debug, Default)]
pub(super) struct EngineLoads(Vec<(String, f32)>);

impl EngineLoads {
    /// The sum for `engines`. Drivers leave out those that were never used.
    pub(super) fn sum(&self, engines: &[&str]) -> f32 {
        let matching = |(name, _): &&(String, f32)| engines.contains(&name.as_str());
        let matching = self.0.iter().filter(matching);
        // Not `sum`, which gives -0 for an empty list.
        let sum = matching.fold(0., |sum, (_, load)| sum + load);
        // Some engines have several units, and each process counts the time on its own.
        sum.min(100.)
    }

    #[cfg(test)]
    pub(super) fn new(loads: &[(&str, f32)]) -> Self {
        let own = |(name, load): &(&str, f32)| ((*name).to_owned(), *load);
        Self(loads.iter().map(own).collect())
    }
}

/// Turns [`Scan`]s into [`Loads`].
#[derive(Default)]
pub(super) struct EngineMeter {
    previous: Option<(Instant, Scan)>,
    loads: Option<Loads>,
}

impl EngineMeter {
    /// The latest ones. `None` until two samples exist, or if the drivers do not report them.
    pub(super) fn loads(&self) -> Option<&Loads> {
        self.loads.as_ref()
    }

    pub(super) fn sample(&mut self, step: Step, now: Instant, scan: Scan) {
        if step == Step::TooSoon {
            return;
        }
        let previous = self.previous.take().filter(|_| step == Step::Delta);
        self.loads = previous
            // Even with every card idle, there is at least whatever draws the screen.
            .filter(|(_, before)| !before.is_empty() && !scan.is_empty())
            .map(|(then, before)| {
                loads_between(&before, &scan, now.duration_since(then).as_nanos() as f64)
            });
        self.previous = Some((now, scan));
    }
}

pub(super) fn loads_between(before: &Scan, after: &Scan, elapsed: f64) -> Loads {
    let mut loads = Loads::default();
    for (client, times) in after {
        // One that just appeared has no earlier sample.
        let Some(previous) = before.get(client) else {
            continue;
        };
        let EngineLoads(card) = loads.0.entry(client.card.clone()).or_default();
        for (engine, time) in times {
            // Missing until its first use.
            let earlier = previous.get(engine).copied().unwrap_or(0);
            let load = (time.saturating_sub(earlier) as f64 / elapsed * 100.) as f32;
            match card.iter_mut().find(|(name, _)| name == engine) {
                Some((_, sum)) => *sum += load,
                None => card.push((engine.clone(), load)),
            }
        }
    }
    loads
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::gpu::clients::{Client, EngineTimes};

    fn client(card: &str, id: u64, times: &[(&str, u64)]) -> (Client, EngineTimes) {
        let client = Client {
            card: card.into(),
            id,
        };
        let millis = |(engine, millis): &(&str, u64)| ((*engine).to_owned(), millis * 1_000_000);
        (client, times.iter().map(millis).collect())
    }

    #[test]
    fn adds_up_the_processes_of_each_card() {
        let start = Instant::now();
        let mut meter = EngineMeter::default();
        let before = [
            client("a", 1, &[("gfx", 1000)]),
            client("a", 2, &[("gfx", 0)]),
            client("b", 3, &[("gfx", 0)]),
            client("a", 4, &[("gfx", 0)]),
        ];
        meter.sample(Step::Baseline, start, before.into());
        assert!(meter.loads().is_none());

        let after = [
            client("a", 1, &[("gfx", 1500), ("dec", 200)]),
            client("a", 2, &[("gfx", 100)]),
            client("b", 3, &[("gfx", 5000)]),
            // Since long before the last sample, for all that is known.
            client("a", 5, &[("gfx", 9000)]),
        ];
        meter.sample(Step::Delta, start + Duration::from_secs(2), after.into());
        let loads = meter.loads().unwrap();
        assert_eq!(loads.of("a").sum(&["gfx"]), 30.);
        assert_eq!(loads.of("a").sum(&["dec", "jpeg"]), 10.);
        assert_eq!(loads.of("a").sum(&["enc"]).to_bits(), 0, "not even -0");
        assert_eq!(loads.of("b").sum(&["gfx"]), 100., "never more");
        assert_eq!(loads.of("c").sum(&["gfx"]), 0.);
        assert_eq!(loads.busiest(), 100.);
        assert_eq!(Loads::default().busiest(), 0.);
    }

    #[test]
    fn a_pause_drops_the_loads_and_a_quick_sample_keeps_them() {
        let start = Instant::now();
        let at = |seconds| start + Duration::from_secs(seconds);
        let scan = |time| Scan::from([client("a", 1, &[("gfx", time)])]);
        let mut meter = EngineMeter::default();
        meter.sample(Step::Baseline, at(0), scan(0));
        meter.sample(Step::Delta, at(1), scan(500));
        meter.sample(Step::TooSoon, at(1), scan(501));
        assert_eq!(meter.loads().unwrap().of("a").sum(&["gfx"]), 50.);
        meter.sample(Step::Baseline, at(60), scan(900));
        assert!(meter.loads().is_none());
        // A kernel that does not report them.
        meter.sample(Step::Delta, at(61), Scan::new());
        meter.sample(Step::Delta, at(62), Scan::new());
        assert!(meter.loads().is_none());
    }
}
