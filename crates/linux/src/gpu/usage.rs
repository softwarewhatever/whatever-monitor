//! How much groups of processes, such as apps, use the graphics cards.

use monitor_core::Step;
use std::{collections::HashMap, hash::Hash, time::Instant};

use super::{
    clients::{Clients, Scan},
    engines::{self, loads_between},
};

pub(crate) struct UsageMeter {
    clients: Clients,
    previous: Option<(Instant, Scan)>,
}

impl UsageMeter {
    pub(crate) const SOURCE: &str = engines::SOURCE;

    pub(crate) fn new() -> Self {
        Self {
            clients: Clients::new("/proc"),
            previous: None,
        }
    }

    /// The load, in percent, of the engine that each group keeps the busiest. A group that uses no
    /// card is missing, and so is idle. `None` until two samples exist, or if the drivers do not
    /// report it.
    pub(crate) fn sample<G: Copy + Eq + Hash>(
        &mut self,
        step: Step,
        now: Instant,
        groups: &HashMap<u32, G>,
    ) -> Option<HashMap<G, f32>> {
        let previous = self.previous.take().filter(|_| step == Step::Delta);
        let processes = groups.keys().copied().collect();
        let scan = self.clients.scan_processes(now, processes);
        let usage = previous
            .filter(|(_, before)| !before.is_empty() && !scan.is_empty())
            .map(|(then, before)| {
                let mut by_group: HashMap<G, Scan> = HashMap::new();
                for (client, times) in &scan {
                    let process = self.clients.process(client);
                    if let Some(group) = process.and_then(|process| groups.get(&process)) {
                        let scan = by_group.entry(*group).or_default();
                        scan.insert(client.clone(), times.clone());
                    }
                }
                let elapsed = now.duration_since(then).as_nanos() as f64;
                let usage = |scan: &Scan| loads_between(&before, scan, elapsed).busiest();
                by_group
                    .iter()
                    .map(|(group, scan)| (*group, usage(scan)))
                    .collect()
            });
        self.previous = Some((now, scan));
        usage
    }
}
