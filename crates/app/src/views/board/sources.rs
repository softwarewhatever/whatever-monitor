//! Where the readings of a block come from, and what they are called.

use std::sync::Arc;

use gpui::{App, Context, SharedString};
use monitor_core::{
    CpuSnapshot, DiskSnapshot, GpuSnapshot, MemoryMetric, MemorySnapshot, Recordable, SsdSnapshot,
    Temperatures,
};

use crate::{
    board::{Block, Reading, Scale},
    hub::{Hub, TopicSubscription},
    layout::Page,
    views::chart::Plotted,
};

/// Subscriptions to the topics that some readings need, and to no others.
#[derive(Default)]
pub struct Sources {
    cpu: Option<TopicSubscription<CpuSnapshot>>,
    memory: Option<TopicSubscription<MemorySnapshot>>,
    gpus: Option<TopicSubscription<GpuSnapshot>>,
    disks: Option<TopicSubscription<DiskSnapshot>>,
    ssds: Option<TopicSubscription<SsdSnapshot>>,
}

/// The recent past of one reading.
pub struct Measured {
    /// Names the topic: lines of the same one get their samples together.
    pub track: &'static str,
    pub samples: Arc<[Option<f32>]>,
    /// How many samples were ever added.
    pub end: u64,
}

impl Measured {
    pub fn latest(&self) -> Option<f32> {
        *self.samples.last()?
    }
}

/// Subscribes only if it is needed and was not before.
fn need<T: Recordable>(
    topic: &mut Option<TopicSubscription<T>>,
    is_needed: bool,
    cx: &mut Context<impl Sized + 'static>,
) {
    if !is_needed {
        *topic = None;
    } else if topic.is_none() {
        *topic = Some(cx.global::<Hub>().clone().subscribe(cx));
    }
}

fn latest<T: Recordable>(topic: &Option<TopicSubscription<T>>, cx: &App) -> Option<Arc<T>> {
    topic.as_ref()?.latest(cx)
}

impl Sources {
    /// Everything that a block could show.
    pub fn all(cx: &mut Context<impl Sized + 'static>) -> Self {
        let mut this = Self::default();
        need(&mut this.cpu, true, cx);
        need(&mut this.memory, true, cx);
        need(&mut this.gpus, true, cx);
        need(&mut this.disks, true, cx);
        need(&mut this.ssds, true, cx);
        this
    }

    /// Subscribes to what `block` shows, and ends the other subscriptions.
    pub fn follow(&mut self, block: Option<&Block>, cx: &mut Context<impl Sized + 'static>) {
        let lines = block.map_or(&[][..], Block::lines);
        let is_needed = |topic: fn(&Reading) -> bool| lines.iter().any(|line| topic(&line.reading));
        use Reading::*;
        let cpu = is_needed(|it| matches!(it, Cpu | Core { .. } | CpuTemperature));
        need(&mut self.cpu, cpu, cx);
        let memory = is_needed(|it| matches!(it, Memory { .. }));
        need(&mut self.memory, memory, cx);
        let gpus = is_needed(|it| matches!(it, Gpu { .. } | GpuTemperature { .. }));
        need(&mut self.gpus, gpus, cx);
        let disks = is_needed(|it| matches!(it, Disk { .. }));
        need(&mut self.disks, disks, cx);
        let ssds = is_needed(|it| matches!(it, DiskTemperature { .. }));
        need(&mut self.ssds, ssds, cx);
    }

    pub fn cpu(&self, cx: &App) -> Option<Arc<CpuSnapshot>> {
        latest(&self.cpu, cx)
    }

    pub fn memory(&self, cx: &App) -> Option<Arc<MemorySnapshot>> {
        latest(&self.memory, cx)
    }

    pub fn gpus(&self, cx: &App) -> Option<Arc<GpuSnapshot>> {
        latest(&self.gpus, cx)
    }

    pub fn disks(&self, cx: &App) -> Option<Arc<DiskSnapshot>> {
        latest(&self.disks, cx)
    }

    pub fn ssds(&self, cx: &App) -> Option<Arc<SsdSnapshot>> {
        latest(&self.ssds, cx)
    }

    /// `None` if there are no samples of it, such as those of a device that is not there.
    pub fn measured(&self, reading: &Reading, cx: &App) -> Option<Measured> {
        let measured = |track, samples: &Arc<[Option<f32>]>, end| Measured {
            track,
            samples: samples.clone(),
            end,
        };
        let temperature = |track, temperatures: &Temperatures| {
            let is_known = temperatures.is_known();
            is_known.then(|| measured(track, &temperatures.samples, temperatures.end))
        };
        match reading {
            Reading::Cpu => {
                let cpu = self.cpu(cx)?;
                Some(measured("cpu", &cpu.history, cpu.history_end))
            }
            Reading::Core { id } => {
                let cpu = self.cpu(cx)?;
                let core = cpu.core_history.iter().find(|core| core.id == *id)?;
                Some(measured("cpu", &core.samples, cpu.history_end))
            }
            Reading::Memory { metric } => {
                let memory = self.memory(cx)?;
                let samples = memory.history.get(*metric)?;
                Some(measured("memory", samples, memory.history_end))
            }
            Reading::Gpu { card, metric } => {
                let gpus = self.gpus(cx)?;
                let gpu = gpus.gpus.iter().find(|gpu| gpu.info.address == *card)?;
                let samples = gpu.history.get(*metric)?;
                Some(measured("gpu", samples, gpus.history_end))
            }
            Reading::Disk { disk, metric } => {
                let disks = self.disks(cx)?;
                let disk = disks.disks.iter().find(|it| it.info.name == *disk)?;
                let samples = disk.history.get(*metric)?;
                Some(measured("disk", samples, disks.history_end))
            }
            Reading::CpuTemperature => temperature("cpu", &self.cpu(cx)?.temperatures),
            Reading::GpuTemperature { card } => {
                let gpus = self.gpus(cx)?;
                let gpu = gpus.gpus.iter().find(|gpu| gpu.info.address == *card)?;
                temperature("gpu", &gpu.temperatures)
            }
            Reading::DiskTemperature { disk } => {
                let ssds = self.ssds(cx)?;
                let ssd = ssds.ssds.iter().find(|ssd| ssd.info.name == *disk)?;
                temperature("ssd", &ssd.temperatures)
            }
        }
    }

    /// What a reading is called next to those of anything else. A device is only named if there are
    /// several, or if it is not there.
    pub fn name(&self, reading: &Reading, cx: &App) -> SharedString {
        let of = |thing: &str, label: &str| format!("{thing} {}", in_sentence(label)).into();
        match reading {
            Reading::Cpu | Reading::CpuTemperature => "CPU".into(),
            Reading::Core { id } => format!("Core {id}").into(),
            Reading::Memory { metric } => match metric {
                MemoryMetric::Ram | MemoryMetric::Swap | MemoryMetric::Waiting => {
                    metric.label().into()
                }
                MemoryMetric::Apps | MemoryMetric::Cache | MemoryMetric::Kernel => {
                    of("Memory", metric.label())
                }
            },
            Reading::Gpu { card, metric } => of(&self.card_name(card, cx), metric.label()),
            Reading::GpuTemperature { card } => self.card_name(card, cx).into(),
            Reading::Disk { disk, metric } => {
                let snapshot = self.disks(cx);
                let names = snapshot.iter().flat_map(|it| &it.disks);
                of(only(names.map(|it| &it.info.name), disk), metric.label())
            }
            Reading::DiskTemperature { disk } => {
                let snapshot = self.ssds(cx);
                let names = snapshot.iter().flat_map(|it| &it.ssds);
                only(names.map(|it| &it.info.name), disk).to_owned().into()
            }
        }
    }

    fn card_name(&self, address: &str, cx: &App) -> String {
        let snapshot = self.gpus(cx);
        let gpus = snapshot.as_ref().map_or(&[][..], |it| &it.gpus);
        match gpus.iter().find(|gpu| gpu.info.address == address) {
            Some(_) if gpus.len() == 1 => "GPU".into(),
            Some(gpu) => gpu.info.name.clone(),
            None => format!("GPU {address}"),
        }
    }
}

/// "Disk" if it is the only one.
fn only<'a>(mut names: impl Iterator<Item = &'a String>, name: &'a str) -> &'a str {
    match (names.next(), names.next()) {
        (Some(first), None) if first == name => "Disk",
        _ => name,
    }
}

/// "Video decode" becomes "video decode", but "VRAM" and "3D" stay.
fn in_sentence(label: &str) -> String {
    let mut chars = label.chars();
    match (chars.next(), chars.next()) {
        (Some(first), Some(second)) if second.is_lowercase() => {
            let rest = &label[first.len_utf8()..];
            first.to_lowercase().chain(rest.chars()).collect()
        }
        _ => label.to_owned(),
    }
}

/// What a block is about, such as "CPU · Memory".
pub fn title(block: &Block) -> SharedString {
    match block.scale() {
        None => return "Empty".into(),
        Some(Scale::Celsius | Scale::DiskCelsius) => return "Temperature".into(),
        Some(Scale::Percent) => {}
    }
    let mut topics = Vec::new();
    for line in block.lines() {
        let page = match line.reading {
            Reading::Cpu | Reading::Core { .. } | Reading::CpuTemperature => Page::Cpu,
            Reading::Memory { .. } => Page::Memory,
            Reading::Gpu { .. } | Reading::GpuTemperature { .. } => Page::Gpu,
            Reading::Disk { .. } | Reading::DiskTemperature { .. } => Page::Disks,
        };
        if !topics.contains(&page.label()) {
            topics.push(page.label());
        }
    }
    topics.join(" · ").into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_fit_in_a_sentence() {
        assert_eq!(in_sentence("Video decode"), "video decode");
        assert_eq!(in_sentence("VRAM"), "VRAM");
        assert_eq!(in_sentence("3D"), "3D");
        assert_eq!(in_sentence(""), "");
    }

    #[test]
    fn only_one_of_several_disks_is_named() {
        let names = ["a".to_owned(), "b".to_owned()];
        assert_eq!(only(names[..1].iter(), "a"), "Disk");
        assert_eq!(only(names.iter(), "a"), "a");
        assert_eq!(only(names[..1].iter(), "gone"), "gone");
    }
}
