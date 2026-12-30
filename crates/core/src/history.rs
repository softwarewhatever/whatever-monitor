use std::{collections::VecDeque, fmt::Debug, sync::Arc};

use crate::{
    CoreHistory, CpuUsage, DiskInfo, DiskMetric, GpuInfo, GpuMetric, MemoryMetric,
    NetworkAdapterInfo, NetworkMetric, NetworkRates, TrafficChart,
};

/// Ring buffer of the latest samples behind a chart, where `None` marks a pause.
pub struct History<T> {
    slots: VecDeque<Option<T>>,
    end: u64,
}

pub type CpuHistory = History<CpuUsage>;

pub type MemoryHistory = History<Measured<MemoryMetric>>;

/// What each graphics card reported.
pub type GpuHistory = History<Vec<(Arc<GpuInfo>, Measured<GpuMetric>)>>;

/// What each disk was doing.
pub type DiskHistory = History<Vec<(Arc<DiskInfo>, Measured<DiskMetric>)>>;

/// How much went through each network adapter.
pub type NetworkHistory = History<Vec<(Arc<NetworkAdapterInfo>, NetworkRates)>>;

/// What a sensor of each device said, such as how hot it was, by what the device is.
pub type SensorHistory<D> = History<Vec<(Arc<D>, f32)>>;

/// What a sensor of one device said recently: its temperature in degrees Celsius, or its power in
/// watts.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SensorSamples {
    /// Oldest first, where `None` marks when it was not measured.
    pub samples: Arc<[Option<f32>]>,
    /// How many samples have ever been added, including those dropped since.
    pub end: u64,
}

impl SensorSamples {
    /// Whether any of them was measured.
    pub fn is_known(&self) -> bool {
        self.samples.iter().any(Option::is_some)
    }
}

/// Something that a chart can show over time. Its samples are from 0 to 100, which is the top of the
/// axis: what is not a percentage is relative to a top that the chart of the page chooses.
pub trait Metric: Copy + Eq + Debug + Send + Sync + 'static {
    /// In the order to list them.
    const ALL: &'static [Self];
}

/// The metrics known at one moment.
pub type Measured<M> = Vec<(M, f32)>;

/// The recent past of several metrics, which all share the same slots.
#[derive(Debug, Clone, PartialEq)]
pub struct Lines<M>(Vec<(M, Arc<[Option<f32>]>)>);

impl<M> Default for Lines<M> {
    fn default() -> Self {
        Self(Vec::new())
    }
}

impl<M: Metric> Lines<M> {
    /// Oldest first, where `None` marks when it was not measured. Without it, that was all along.
    pub fn get(&self, metric: M) -> Option<&Arc<[Option<f32>]>> {
        let (_, samples) = self.0.iter().find(|(other, _)| *other == metric)?;
        Some(samples)
    }

    pub fn latest(&self, metric: M) -> Option<f32> {
        *self.get(metric)?.last()?
    }
}

impl<M: Metric> FromIterator<(M, Arc<[Option<f32>]>)> for Lines<M> {
    fn from_iter<I: IntoIterator<Item = (M, Arc<[Option<f32>]>)>>(lines: I) -> Self {
        Self(lines.into_iter().collect())
    }
}

impl<T> Default for History<T> {
    fn default() -> Self {
        Self {
            slots: VecDeque::new(),
            end: 0,
        }
    }
}

impl<T> History<T> {
    pub const LEN: usize = 60;

    pub fn push(&mut self, sample: T) {
        self.push_slot(Some(sample));
    }

    pub fn mark_gap(&mut self) {
        if matches!(self.slots.back(), Some(Some(_))) {
            self.push_slot(None);
        }
    }

    fn push_slot(&mut self, slot: Option<T>) {
        if self.slots.len() == Self::LEN {
            self.slots.pop_front();
        }
        self.slots.push_back(slot);
        self.end += 1;
    }

    /// Slots ever added, including those dropped since.
    pub fn end(&self) -> u64 {
        self.end
    }

    /// One value from each slot, oldest first.
    fn series(&self, value: impl Fn(&T) -> Option<f32>) -> Arc<[Option<f32>]> {
        let value = |slot: &Option<T>| slot.as_ref().and_then(&value);
        self.slots.iter().map(value).collect()
    }

    /// The metrics that were measured in any slot.
    fn lines<M: Metric>(&self, value: impl Fn(&T, M) -> Option<f32>) -> Lines<M> {
        M::ALL
            .iter()
            .map(|&metric| (metric, self.series(|sample| value(sample, metric))))
            .filter(|(_, samples)| samples.iter().any(Option::is_some))
            .collect()
    }
}

fn find<M: Metric>(measured: &Measured<M>, metric: M) -> Option<f32> {
    let (_, value) = measured.iter().find(|(other, _)| *other == metric)?;
    Some(*value)
}

impl CpuHistory {
    pub fn total(&self) -> Arc<[Option<f32>]> {
        self.series(|usage| Some(usage.total))
    }

    /// One series per core online at the latest sample. A core has gaps while it was offline.
    pub fn cores(&self) -> Vec<CoreHistory> {
        let Some(latest) = self.slots.iter().rev().flatten().next() else {
            return Vec::new();
        };
        let history_of = |id| CoreHistory {
            id,
            samples: self.series(|usage| {
                let core = usage.cores.iter().find(|core| core.id == id)?;
                core.usage
            }),
        };
        latest
            .cores
            .iter()
            .map(|core| history_of(core.id))
            .collect()
    }
}

impl MemoryHistory {
    pub fn metrics(&self) -> Lines<MemoryMetric> {
        self.lines(find)
    }
}

impl GpuHistory {
    /// Has gaps while the card reported nothing, such as while it was asleep.
    pub fn metrics(&self, gpu: &GpuInfo) -> Lines<GpuMetric> {
        self.lines(|gpus, metric| {
            let (_, measured) = gpus.iter().find(|(info, _)| info.address == gpu.address)?;
            find(measured, metric)
        })
    }
}

impl DiskHistory {
    /// Has gaps while the disk was not there. Another disk that had the same name is not mistaken for
    /// it.
    pub fn metrics(&self, disk: &DiskInfo) -> Lines<DiskMetric> {
        self.lines(|disks, metric| {
            let (_, measured) = disks.iter().find(|(info, _)| **info == *disk)?;
            find(measured, metric)
        })
    }
}

impl NetworkHistory {
    /// Has gaps while the adapter was not there.
    pub fn chart(&self, adapter: &NetworkAdapterInfo) -> TrafficChart {
        let rates_in = |adapters: &Vec<(Arc<NetworkAdapterInfo>, NetworkRates)>| {
            let (_, rates) = adapters.iter().find(|(info, _)| **info == *adapter)?;
            Some(*rates)
        };
        let rates = self.slots.iter().flatten().filter_map(rates_in);
        let top = TrafficChart::top_for(rates);
        let lines = self.lines(|adapters, metric: NetworkMetric| {
            let rate = metric.of(rates_in(adapters)?);
            Some((rate as f64 / top as f64 * 100.) as f32)
        });
        TrafficChart { lines, top }
    }
}

impl<D: PartialEq> SensorHistory<D> {
    /// Has gaps while the device reported nothing or was not there. Another one in its place is not
    /// mistaken for it.
    pub fn of(&self, device: &D) -> SensorSamples {
        let samples = self.series(|devices| {
            let (_, value) = devices.iter().find(|(info, _)| **info == *device)?;
            Some(*value)
        });
        SensorSamples {
            samples,
            end: self.end,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::CoreUsage;

    #[test]
    fn a_core_that_was_offline_has_gaps() {
        let sample = |ids: &[u32]| CpuUsage {
            total: 0.,
            cores: ids
                .iter()
                .map(|&id| CoreUsage {
                    id,
                    usage: Some(10.),
                    asleep: None,
                })
                .collect(),
        };
        let mut history = CpuHistory::default();
        history.push(sample(&[0, 2]));
        history.push(sample(&[0, 1, 2]));
        let cores = history.cores();
        assert_eq!(
            cores.iter().map(|core| core.id).collect::<Vec<_>>(),
            [0, 1, 2]
        );
        assert_eq!(*cores[1].samples, [None, Some(10.)]);
        assert_eq!(*cores[2].samples, [Some(10.), Some(10.)]);
    }

    #[test]
    fn only_what_was_ever_measured_has_a_line() {
        use MemoryMetric::{Ram, Swap, Waiting};
        let mut history = MemoryHistory::default();
        history.push(vec![(Ram, 10.), (Swap, 0.)]);
        history.push(vec![(Ram, 20.)]);
        let lines = history.metrics();
        assert_eq!(**lines.get(Ram).unwrap(), [Some(10.), Some(20.)]);
        assert_eq!(**lines.get(Swap).unwrap(), [Some(0.), None]);
        assert_eq!(lines.get(Waiting), None);
        assert_eq!((lines.latest(Ram), lines.latest(Swap)), (Some(20.), None));
    }

    #[test]
    fn a_device_without_a_temperature_has_gaps() {
        let (a, b) = (Arc::new("a"), Arc::new("b"));
        let mut history = SensorHistory::default();
        history.push(vec![(a.clone(), 40.), (b.clone(), 50.)]);
        history.push(vec![(b.clone(), 51.)]);
        assert_eq!(*history.of(&a).samples, [Some(40.), None]);
        assert_eq!(*history.of(&b).samples, [Some(50.), Some(51.)]);
        assert_eq!(history.of(&b).end, 2);
        assert!(history.of(&a).is_known());
        assert!(!history.of(&"c").is_known());
    }

    #[test]
    fn keeps_the_latest_samples() {
        let mut history = CpuHistory::default();
        for sample in 0..CpuHistory::LEN + 5 {
            history.push(CpuUsage {
                total: sample as f32,
                cores: Vec::new(),
            });
        }
        assert_eq!(history.total().len(), CpuHistory::LEN);
        assert_eq!(history.end(), CpuHistory::LEN as u64 + 5);
        assert_eq!(history.total()[0], Some(5.));
    }
}
