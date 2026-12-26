use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant},
};

use monitor_core::{
    AdapterKind, Cadence, Collector, Failure, FailureCause, FailureLog, LoadFailure,
    NetworkAdapter, NetworkAdapterInfo, NetworkHistory, NetworkSnapshot, Step, TrafficChart,
    TrafficMeter,
};

use crate::{
    interfaces::{self, Interface},
    readings::{AdapterKindAdapter, LinkSpeedAdapter},
};

/// The network adapters, and how much goes through each. They may come and go at any time.
pub struct NetworkCollector {
    cadence: Cadence,
    /// By index.
    known: HashMap<u32, Known>,
    history: NetworkHistory,
    failures: FailureLog,
}

struct Known {
    info: Arc<NetworkAdapterInfo>,
    meter: TrafficMeter,
}

impl NetworkCollector {
    pub fn new() -> Self {
        Self {
            cadence: Cadence::new(Duration::from_secs(1)),
            known: HashMap::new(),
            history: NetworkHistory::default(),
            failures: FailureLog::default(),
        }
    }

    /// `None` if it is of no interest. The addresses are left out.
    fn sample(&mut self, interface: Interface, step: Step, now: Instant) -> Option<NetworkAdapter> {
        let is_hardware = interface.is_hardware;
        let if_type = interface.if_type;
        let kind = AdapterKindAdapter {
            if_type,
            is_hardware,
        }
        .kind()?;
        // Windows always has about a dozen that are not in use, such as "WAN Miniport".
        if !is_hardware && !interface.is_up {
            return None;
        }
        let info = NetworkAdapterInfo {
            name: interface.name,
            model: is_hardware.then_some(interface.description),
            kind,
        };
        let known = self.known.entry(interface.index).or_insert_with(|| Known {
            info: info.clone().into(),
            meter: TrafficMeter::default(),
        });
        // The user can rename it.
        if *known.info != info {
            known.info = info.into();
        }
        let speed = LinkSpeedAdapter {
            receive: interface.receive_speed,
            transmit: interface.transmit_speed,
        };
        Some(NetworkAdapter {
            info: known.info.clone(),
            connected: interface.is_up,
            // The others make one up.
            link_mbps: (is_hardware && interface.is_up)
                .then(|| speed.mbps())
                .flatten(),
            addresses: Vec::new(),
            rates: known.meter.sample(step, now, Some(interface.total)),
            total: Some(interface.total),
            chart: TrafficChart::default(),
        })
    }
}

impl Default for NetworkCollector {
    fn default() -> Self {
        Self::new()
    }
}

impl LoadFailure for NetworkCollector {
    fn load_failures(&self) -> Vec<Failure> {
        self.failures.failures().to_vec()
    }
}

impl Collector for NetworkCollector {
    type Output = NetworkSnapshot;

    fn interval(&self) -> Duration {
        self.cadence.interval()
    }

    fn collect(&mut self) -> NetworkSnapshot {
        let now = Instant::now();
        let step = self.cadence.step(now);
        self.failures.clear();
        self.failures
            .add("Network folders", "WNet", FailureCause::Unsupported);
        let interfaces = interfaces::interfaces();
        let interfaces = self.failures.load("Adapters", "GetIfTable2", interfaces);
        let interfaces = interfaces.unwrap_or_default();
        self.known
            .retain(|index, _| interfaces.iter().any(|it| it.index == *index));
        let mut adapters: Vec<_> = interfaces
            .into_iter()
            .filter_map(|interface| {
                let index = interface.index;
                Some((index, self.sample(interface, step, now)?))
            })
            .collect();

        let addresses = interfaces::addresses();
        let addresses = self
            .failures
            .load("Addresses", "GetAdaptersAddresses", addresses);
        for (index, address) in addresses.into_iter().flatten() {
            if let Some((_, adapter)) = adapters.iter_mut().find(|(other, _)| *other == index) {
                adapter.addresses.push(address);
            }
        }
        let mut adapters: Vec<_> = adapters.into_iter().map(|(_, adapter)| adapter).collect();
        for adapter in &mut adapters {
            // The ones people know first.
            adapter.addresses.sort();
        }
        adapters.sort_by_cached_key(|adapter| {
            let kind = adapter.info.kind;
            let order = AdapterKind::ALL.iter().position(|other| *other == kind);
            (order, adapter.info.name.clone())
        });

        let mut snapshot = NetworkSnapshot {
            adapters,
            shares: Vec::new(),
            history_end: 0,
        };
        match step {
            Step::TooSoon => {}
            Step::Baseline => self.history.mark_gap(),
            Step::Delta => self.history.push(snapshot.measured()),
        }
        snapshot.set_history(&self.history);
        snapshot
    }
}
