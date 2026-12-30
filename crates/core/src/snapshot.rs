use std::{collections::HashMap, net::IpAddr, sync::Arc, time::Duration};

use serde::{Deserialize, Serialize};

use crate::{
    DiskHistory, GpuHistory, Lines, Measured, Metric, NetworkHistory, SensorHistory, SensorSamples,
    Timestamp, TrafficChart,
};

/// What the CPU is. Unlike the rest of [`CpuSnapshot`], it is read only once.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CpuInfo {
    pub model: Option<String>,
    /// Physical cores.
    pub cores: u32,
    /// Logical cores, which are the ones usage is measured for.
    pub threads: u32,
    /// Normalized brand name, such as "AMD" or "Intel".
    pub vendor: Option<String>,
    /// Raw vendor identifier from the processor, such as "AuthenticAMD".
    pub vendor_id: Option<String>,
    /// Such as "x86_64" or "aarch64".
    pub architecture: Option<String>,
    /// Number of physical CPU sockets/packages.
    pub packages: Option<u32>,
    pub family: Option<u32>,
    pub model_id: Option<u32>,
    pub stepping: Option<u32>,
    pub microcode: Option<String>,
    pub min_mhz: Option<u32>,
    pub base_mhz: Option<u32>,
    pub max_mhz: Option<u32>,
    pub scaling_driver: Option<String>,
    /// Such as "AMD-V (SVM)" or "Intel VT-x (VMX)".
    pub virtualization: Option<String>,
    /// Physical and virtual address widths in bits.
    pub address_bits: Option<(u32, u32)>,
    pub caches: Vec<CpuCache>,
    /// Notable instruction set extensions supported by the processor.
    pub extensions: Vec<String>,
}

/// One level/type of CPU cache.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CpuCache {
    pub level: u32,
    /// Such as "Data", "Instruction", or "Unified".
    pub kind: String,
    /// Size of a single instance, in bytes.
    pub size: u64,
    /// How many instances of this cache exist across the CPU.
    pub instances: u32,
}

/// Readings a machine may not offer, such as inside most virtual machines.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CpuSensors {
    /// Clock of each logical core that reports one.
    pub clocks: Vec<CoreClock>,
    /// The highest clock currently allowed. It moves with the power profile, which can turn boost
    /// off.
    pub limit_mhz: Option<f32>,
    pub temperature_celsius: Option<f32>,
    /// Of the whole chip, with the graphics in it. Also `None` until two samples exist, where it is
    /// counted as energy.
    pub power_watts: Option<f32>,
}

impl CpuSensors {
    pub fn average_mhz(&self) -> Option<f32> {
        let sum: f32 = self.clocks.iter().map(|clock| clock.mhz).sum();
        (!self.clocks.is_empty()).then_some(sum / self.clocks.len() as f32)
    }

    pub fn core_mhz(&self, id: u32) -> Option<f32> {
        let clock = self.clocks.iter().find(|clock| clock.id == id)?;
        Some(clock.mhz)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CoreClock {
    pub id: u32,
    pub mhz: f32,
}

/// All usages are percentages from 0 to 100.
#[derive(Debug, Clone, PartialEq)]
pub struct CpuSnapshot {
    /// Shared by every snapshot, since it never changes.
    pub info: Arc<CpuInfo>,
    pub sensors: CpuSensors,
    /// `None` until two samples exist to compute a delta from.
    pub usage: Option<CpuUsage>,
    /// Total usage, oldest first. `None` marks a pause in collection.
    pub history: Arc<[Option<f32>]>,
    /// The same slots as `history`, for each core.
    pub core_history: Vec<CoreHistory>,
    /// How many entries have ever been added to `history`, including those dropped since.
    pub history_end: u64,
    pub temperatures: SensorSamples,
    /// In watts.
    pub power: SensorSamples,
}

impl CpuSnapshot {
    /// What goes in a [`SensorHistory`] for this moment.
    pub fn measured_temperatures(&self) -> Vec<(Arc<CpuInfo>, f32)> {
        let celsius = self.sensors.temperature_celsius;
        let measured = celsius.map(|celsius| (self.info.clone(), celsius));
        measured.into_iter().collect()
    }

    pub fn set_temperatures(&mut self, history: &SensorHistory<CpuInfo>) {
        self.temperatures = history.of(&self.info);
    }

    /// Like [`Self::measured_temperatures`], for the power.
    pub fn measured_power(&self) -> Vec<(Arc<CpuInfo>, f32)> {
        let watts = self.sensors.power_watts;
        let measured = watts.map(|watts| (self.info.clone(), watts));
        measured.into_iter().collect()
    }

    pub fn set_power(&mut self, history: &SensorHistory<CpuInfo>) {
        self.power = history.of(&self.info);
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct CoreHistory {
    pub id: u32,
    pub samples: Arc<[Option<f32>]>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CpuUsage {
    pub total: f32,
    pub cores: Vec<CoreUsage>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CoreUsage {
    pub id: u32,
    /// `None` until the core has been online for two samples.
    pub usage: Option<f32>,
    /// How much of the time it was in deep sleep, in whole percent since the usage is no finer.
    /// `None` also if the machine does not report it.
    pub asleep: Option<u8>,
}

impl CoreUsage {
    /// Even a core with nothing to do wakes up briefly, many times per second.
    const ASLEEP_FROM: u8 = 90;

    /// Whether it slept through practically all of the time, so that its clock means little.
    pub fn is_asleep(&self) -> bool {
        self.asleep
            .is_some_and(|asleep| asleep >= Self::ASLEEP_FROM)
    }
}

/// What the RAM is. Unlike the rest of [`MemorySnapshot`], it is read only once.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MemoryInfo {
    /// Slots for modules, whether they hold one or not. `None` if the machine does not say.
    pub slots: Option<u32>,
    /// Maximum capacity the memory controller/board supports, in bytes.
    pub max_capacity: Option<u64>,
    pub modules: Vec<MemoryModule>,
    /// Every physical slot reported by firmware, populated or empty.
    pub slot_details: Vec<MemorySlot>,
}

impl MemoryInfo {
    /// More than [`MemorySnapshot::total`], which lacks what is reserved for the hardware.
    pub fn installed(&self) -> Option<u64> {
        let sum = self.modules.iter().map(|module| module.size).sum();
        (!self.modules.is_empty()).then_some(sum)
    }

    /// Physical slots when available, or synthesized slots from `modules` and `slots` for older
    /// recordings.
    pub fn effective_slots(&self) -> Vec<MemorySlot> {
        if !self.slot_details.is_empty() {
            return self.slot_details.clone();
        }
        let total = self
            .slots
            .unwrap_or(self.modules.len() as u32)
            .max(self.modules.len() as u32);
        (0..total)
            .map(|index| {
                let module = self.modules.get(index as usize).cloned();
                MemorySlot {
                    index,
                    locator: None,
                    bank_locator: None,
                    form_factor: module
                        .as_ref()
                        .and_then(|module| module.form_factor.clone()),
                    module,
                }
            })
            .collect()
    }
}

/// One physical memory slot on the motherboard, populated or empty.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MemorySlot {
    pub index: u32,
    pub locator: Option<String>,
    pub bank_locator: Option<String>,
    pub form_factor: Option<String>,
    pub module: Option<MemoryModule>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct MemoryModule {
    /// In bytes.
    pub size: u64,
    /// Such as "DDR4".
    pub kind: Option<String>,
    /// The speed it runs at in MT/s, which is twice its clock in MHz.
    pub speed: Option<u32>,
    /// The maximum rated speed reported by firmware, in MT/s.
    pub max_speed: Option<u32>,
    pub brand: Option<String>,
    pub part: Option<String>,
    pub serial: Option<String>,
    pub form_factor: Option<String>,
    pub type_detail: Option<String>,
    pub rank: Option<u32>,
    pub data_width: Option<u32>,
    pub total_width: Option<u32>,
    /// Configured or XMP/JEDEC voltage in millivolts.
    pub voltage_mv: Option<u32>,
    /// What the module is rated for at this speed. The ones in use can only be read as root.
    pub timings: Option<MemoryTimings>,
}

/// In clock cycles.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemoryTimings {
    /// The latency known as CL.
    pub cas: u32,
    pub row_to_column: u32,
    pub precharge: u32,
    pub active: u32,
}

/// How much of the last ten seconds was lost waiting for something, in percent.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pressure {
    /// At least one task was waiting.
    pub some: f32,
    /// Every task that was not idle was waiting.
    pub full: f32,
}

/// Swap kept in RAM in compressed form, in bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CompressedMemory {
    pub original: u64,
    /// The RAM it takes.
    pub stored: u64,
}

/// Per second.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemoryRates {
    /// Accesses that had to wait for a disk or for swap.
    pub hard_faults: u64,
    /// In bytes.
    pub swapped_in: u64,
    pub swapped_out: u64,
}

/// Sizes in bytes. Whatever is `None` is not reported by the machine, or was not measured yet when
/// it was recorded.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MemorySnapshot {
    /// Shared by every snapshot, since it never changes.
    pub info: Arc<MemoryInfo>,
    pub total: u64,
    pub available: u64,
    pub cached: u64,
    pub swap_total: u64,
    pub swap_free: u64,
    pub details: Option<MemoryDetails>,
    pub pressure: Option<Pressure>,
    pub compressed: Option<CompressedMemory>,
    /// Also `None` until two samples exist to compute a delta from.
    pub rates: Option<MemoryRates>,
    /// Of all modules. Few machines measure it. Also `None` until two samples exist.
    pub power_watts: Option<f32>,
    pub history: Lines<MemoryMetric>,
    /// How many entries have ever been added to `history`, including those dropped since.
    pub history_end: u64,
    /// In watts.
    pub power: SensorSamples,
}

/// What the memory's chart can show. All but [`MemoryMetric::Swap`] and [`MemoryMetric::Waiting`] are
/// parts of the RAM. Settings save it, so rename one only with `#[serde(alias = "...")]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MemoryMetric {
    Ram,
    Swap,
    Apps,
    Cache,
    Kernel,
    /// Time lost waiting for memory.
    Waiting,
}

impl Metric for MemoryMetric {
    const ALL: &'static [Self] = &[
        Self::Ram,
        Self::Swap,
        Self::Apps,
        Self::Cache,
        Self::Kernel,
        Self::Waiting,
    ];
}

/// `None` if there is no whole to be a part of.
fn percent(part: u64, whole: u64) -> Option<f32> {
    (whole > 0).then_some((part as f64 / whole as f64 * 100.) as f32)
}

/// What the memory is used for, in bytes. The parts overlap, so they do not add up to the total.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MemoryDetails {
    /// Not used for anything, not even as a cache.
    pub free: u64,
    /// Promised to processes, whether they have used it or not. It may exceed the limit.
    pub committed: u64,
    pub commit_limit: u64,
    /// Used recently, so the last to be reclaimed.
    pub active: u64,
    pub inactive: u64,
    /// Data of processes that no file backs.
    pub anonymous: u64,
    /// Files mapped by processes.
    pub mapped: u64,
    pub shared: u64,
    pub buffers: u64,
    /// Caches of the kernel that it can give back.
    pub slab_reclaimable: u64,
    pub slab_unreclaimable: u64,
    pub page_tables: u64,
    pub kernel_stacks: u64,
    /// Waiting to be written to disk, or being written.
    pub dirty: u64,
}

impl MemorySnapshot {
    pub fn used(&self) -> u64 {
        self.total.saturating_sub(self.available)
    }

    /// `None` until the total is known.
    pub fn used_percent(&self) -> Option<f32> {
        percent(self.used(), self.total)
    }

    /// What goes in a [`MemoryHistory`](crate::MemoryHistory) for this moment. `None` until the total
    /// is known.
    pub fn measured(&self) -> Option<Measured<MemoryMetric>> {
        let used = self.used_percent()?;
        let breakdown = self.breakdown();
        let part =
            |part: fn(&MemoryBreakdown) -> u64| percent(part(breakdown.as_ref()?), self.total);
        let metrics = [
            (MemoryMetric::Ram, Some(used)),
            (
                MemoryMetric::Swap,
                percent(self.swap_used(), self.swap_total),
            ),
            (MemoryMetric::Apps, part(|parts| parts.apps)),
            (MemoryMetric::Cache, part(|parts| parts.cache)),
            (MemoryMetric::Kernel, part(|parts| parts.kernel)),
            (
                MemoryMetric::Waiting,
                self.pressure.map(|pressure| pressure.some),
            ),
        ];
        Some(known(metrics))
    }

    /// What goes in a [`SensorHistory`] for this moment.
    pub fn measured_power(&self) -> Vec<(Arc<MemoryInfo>, f32)> {
        let measured = self.power_watts.map(|watts| (self.info.clone(), watts));
        measured.into_iter().collect()
    }

    pub fn set_power(&mut self, history: &SensorHistory<MemoryInfo>) {
        self.power = history.of(&self.info);
    }

    pub fn swap_used(&self) -> u64 {
        self.swap_total.saturating_sub(self.swap_free)
    }

    /// Installed RAM that the system cannot use, such as what the integrated graphics take.
    pub fn reserved(&self) -> Option<u64> {
        self.info.installed()?.checked_sub(self.total)
    }

    pub fn breakdown(&self) -> Option<MemoryBreakdown> {
        let details = self.details?;
        let apps = details.anonymous + details.shared;
        let kernel = details.slab_unreclaimable + details.page_tables + details.kernel_stacks;
        // The kernel counts shared memory as cached, but it cannot be dropped like the rest.
        let cache = (self.cached + details.buffers + details.slab_reclaimable)
            .saturating_sub(details.shared);
        let compressed = self.compressed.map(|compressed| compressed.stored);
        let known = apps + kernel + cache + compressed.unwrap_or(0) + details.free;
        Some(MemoryBreakdown {
            apps,
            compressed,
            kernel,
            other: self.total.saturating_sub(known),
            cache,
            free: details.free,
        })
    }
}

/// The whole memory split into parts that do not overlap, in bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemoryBreakdown {
    pub apps: u64,
    /// If unknown, it is part of `other`.
    pub compressed: Option<u64>,
    pub kernel: u64,
    /// Taken directly by drivers, such as for graphics.
    pub other: u64,
    /// Copies of files, given back when needed.
    pub cache: u64,
    pub free: u64,
}

fn known<M>(metrics: impl IntoIterator<Item = (M, Option<f32>)>) -> Measured<M> {
    let known = |(metric, value): (M, Option<f32>)| Some((metric, value?));
    metrics.into_iter().filter_map(known).collect()
}

/// Every graphics card, always in the same order.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GpuSnapshot {
    pub gpus: Vec<Gpu>,
    /// How many entries have ever been added to the histories, including those dropped since. They
    /// all share the same slots.
    pub history_end: u64,
}

impl GpuSnapshot {
    /// What goes in a [`GpuHistory`] for this moment.
    pub fn measured(&self) -> Vec<(Arc<GpuInfo>, Measured<GpuMetric>)> {
        let measured = |gpu: &Gpu| (gpu.info.clone(), gpu.readings.measured());
        self.gpus.iter().map(measured).collect()
    }

    pub fn set_history(&mut self, history: &GpuHistory) {
        for gpu in &mut self.gpus {
            gpu.history = history.metrics(&gpu.info);
        }
        self.history_end = history.end();
    }

    /// What goes in a [`SensorHistory`] for this moment.
    pub fn measured_temperatures(&self) -> Vec<(Arc<GpuInfo>, f32)> {
        let measured = |gpu: &Gpu| Some((gpu.info.clone(), gpu.readings.temperature_celsius?));
        self.gpus.iter().filter_map(measured).collect()
    }

    pub fn set_temperatures(&mut self, history: &SensorHistory<GpuInfo>) {
        for gpu in &mut self.gpus {
            gpu.temperatures = history.of(&gpu.info);
        }
    }

    /// Like [`Self::measured_temperatures`], for the power.
    pub fn measured_power(&self) -> Vec<(Arc<GpuInfo>, f32)> {
        let measured = |gpu: &Gpu| Some((gpu.info.clone(), gpu.readings.power_watts?));
        self.gpus.iter().filter_map(measured).collect()
    }

    pub fn set_power(&mut self, history: &SensorHistory<GpuInfo>) {
        for gpu in &mut self.gpus {
            gpu.power = history.of(&gpu.info);
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Gpu {
    /// Shared by every snapshot, since it never changes.
    pub info: Arc<GpuInfo>,
    /// Powered down for lack of use. Nothing is measured then, since that would wake it up.
    pub asleep: bool,
    pub pcie: Option<PcieLinks>,
    pub readings: GpuReadings,
    pub history: Lines<GpuMetric>,
    pub temperatures: SensorSamples,
    /// In watts.
    pub power: SensorSamples,
}

impl Gpu {
    /// Whether its power is that of the whole chip, with the CPU: one that is part of it has no
    /// sensor of its own.
    pub fn shares_power(&self) -> bool {
        self.info.integrated == Some(true)
    }
}

/// What a graphics card's chart can show. Settings save it, so rename one only with
/// `#[serde(alias = "...")]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum GpuMetric {
    Usage,
    Render,
    Compute,
    Copy,
    VideoDecode,
    VideoEncode,
    /// Instead of the other two, where the hardware does not tell them apart.
    Video,
    Vram,
    Shared,
}

impl Metric for GpuMetric {
    const ALL: &'static [Self] = &[
        Self::Usage,
        Self::Render,
        Self::Compute,
        Self::Copy,
        Self::VideoDecode,
        Self::VideoEncode,
        Self::Video,
        Self::Vram,
        Self::Shared,
    ];
}

/// What a graphics card is.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GpuInfo {
    pub name: String,
    /// Where it is on the PCI bus, such as "0000:03:00.0". Tells apart two of the same model.
    pub address: String,
    /// Whether it is part of the CPU. `None` if unknown.
    pub integrated: Option<bool>,
    /// Normalized brand name, such as "AMD", "NVIDIA", or "Intel".
    pub brand: Option<String>,
    /// Kernel driver name, such as "amdgpu" or "nvidia".
    pub driver: Option<String>,
    pub vendor_id: Option<u32>,
    pub device_id: Option<u32>,
    pub subsystem_vendor_id: Option<u32>,
    pub subsystem_device_id: Option<u32>,
    pub subsystem_vendor: Option<String>,
    pub revision: Option<u32>,
    pub vbios: Option<String>,
    pub boot_vga: Option<bool>,
}

/// What a graphics card reports. How much of it is known depends on its brand and driver.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct GpuReadings {
    /// How much of the time it was doing anything, in percent.
    pub usage: Option<f32>,
    /// Also `None` until two samples exist to compute a delta from.
    pub engines: Option<GpuEngines>,
    /// Memory of its own or, for an integrated one, the RAM set aside for it.
    pub vram: Option<GpuMemory>,
    pub vram_kind: Option<VramKind>,
    /// Ordinary RAM that it can use as well.
    pub shared: Option<GpuMemory>,
    pub clocks: GpuClocks,
    pub temperature_celsius: Option<f32>,
    /// See [`Gpu::shares_power`].
    pub power_watts: Option<f32>,
}

impl GpuReadings {
    pub fn measured(&self) -> Measured<GpuMetric> {
        let engine = |load: fn(&GpuEngines) -> f32| self.engines.as_ref().map(load);
        let (decode, encode, video) = match self.engines.map(|engines| engines.video) {
            Some(VideoUsage::Separate { decode, encode }) => (Some(decode), Some(encode), None),
            Some(VideoUsage::Combined(video)) => (None, None, Some(video)),
            None => (None, None, None),
        };
        let memory = |memory: Option<GpuMemory>| {
            let memory = memory?;
            percent(memory.used, memory.total)
        };
        known([
            (GpuMetric::Usage, self.usage),
            (GpuMetric::Render, engine(|engines| engines.render)),
            (GpuMetric::Compute, engine(|engines| engines.compute)),
            (GpuMetric::Copy, engine(|engines| engines.copy)),
            (GpuMetric::VideoDecode, decode),
            (GpuMetric::VideoEncode, encode),
            (GpuMetric::Video, video),
            (GpuMetric::Vram, memory(self.vram)),
            (GpuMetric::Shared, memory(self.shared)),
        ])
    }
}

/// How busy each part of a graphics card is, in percent. They work at the same time, so they do not
/// add up to the total usage.
///
/// They are summed over the processes this user may inspect, so what other users do is missing.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GpuEngines {
    pub render: f32,
    pub compute: f32,
    pub copy: f32,
    pub video: VideoUsage,
}

/// In percent.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum VideoUsage {
    Separate {
        decode: f32,
        encode: f32,
    },
    /// The hardware does both in one engine and does not say which.
    Combined(f32),
}

/// In bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GpuMemory {
    pub used: u64,
    pub total: u64,
}

/// The technology of the memory. For an integrated card, that of the RAM.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VramKind {
    Ddr2,
    Ddr3,
    Ddr4,
    Ddr5,
    Lpddr4,
    Lpddr5,
    Gddr3,
    Gddr4,
    Gddr5,
    Gddr6,
    Hbm,
    Hbm3e,
    Hbm4,
}

impl VramKind {
    pub const ALL: [Self; 13] = [
        Self::Ddr2,
        Self::Ddr3,
        Self::Ddr4,
        Self::Ddr5,
        Self::Lpddr4,
        Self::Lpddr5,
        Self::Gddr3,
        Self::Gddr4,
        Self::Gddr5,
        Self::Gddr6,
        Self::Hbm,
        Self::Hbm3e,
        Self::Hbm4,
    ];

    /// It is also how recordings store it, so never change one.
    pub fn label(self) -> &'static str {
        match self {
            Self::Ddr2 => "DDR2",
            Self::Ddr3 => "DDR3",
            Self::Ddr4 => "DDR4",
            Self::Ddr5 => "DDR5",
            Self::Lpddr4 => "LPDDR4",
            Self::Lpddr5 => "LPDDR5",
            Self::Gddr3 => "GDDR3",
            Self::Gddr4 => "GDDR4",
            Self::Gddr5 => "GDDR5",
            Self::Gddr6 => "GDDR6",
            Self::Hbm => "HBM",
            Self::Hbm3e => "HBM3E",
            Self::Hbm4 => "HBM4",
        }
    }

    pub fn from_label(label: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.label() == label)
    }

    /// How many transfers it makes for each cycle of the clock that drivers report. `None` where
    /// that is not certain.
    pub fn transfers_per_clock(self) -> Option<u32> {
        match self {
            Self::Ddr2 | Self::Ddr3 | Self::Ddr4 | Self::Ddr5 | Self::Hbm => Some(2),
            Self::Gddr5 => Some(4),
            Self::Gddr6 => Some(16),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct GpuClocks {
    pub core_mhz: Option<f32>,
    pub core_limit_mhz: Option<f32>,
    pub memory_mhz: Option<f32>,
}

/// The connection to the rest of the machine.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PcieLinks {
    /// It slows down to save power.
    pub current: PcieLink,
    pub max: PcieLink,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PcieLink {
    /// Speed of each lane, in GT/s.
    pub speed: f32,
    pub lanes: u32,
}

impl PcieLink {
    /// The version of PCIe that introduced this speed.
    pub fn generation(&self) -> Option<u32> {
        const SPEEDS: [f32; 6] = [2.5, 5., 8., 16., 32., 64.];
        let index = SPEEDS.iter().position(|speed| *speed == self.speed)?;
        Some(index as u32 + 1)
    }
}

/// Every disk that is really there, always in the same order. Disks made of others, such as a RAID,
/// are left out: their volumes belong to the disks underneath.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DiskSnapshot {
    pub disks: Vec<Disk>,
    /// Time lost waiting for input and output. It is mostly that of disks, but the kernel also counts
    /// programs that use `io_uring` to wait for anything else, so it may be high with every disk idle.
    pub pressure: Option<Pressure>,
    /// How many entries have ever been added to the histories, including those dropped since. They
    /// all share the same slots.
    pub history_end: u64,
}

impl DiskSnapshot {
    /// What goes in a [`DiskHistory`] for this moment.
    pub fn measured(&self) -> Vec<(Arc<DiskInfo>, Measured<DiskMetric>)> {
        let measured = |disk: &Disk| {
            let metrics = [
                (
                    DiskMetric::Busy,
                    disk.activity.map(|activity| activity.busy),
                ),
                (DiskMetric::Space, disk.space_percent()),
                (
                    DiskMetric::Waiting,
                    self.pressure.map(|pressure| pressure.some),
                ),
            ];
            (disk.info.clone(), known(metrics))
        };
        self.disks.iter().map(measured).collect()
    }

    pub fn set_history(&mut self, history: &DiskHistory) {
        for disk in &mut self.disks {
            disk.history = history.metrics(&disk.info);
        }
        self.history_end = history.end();
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Disk {
    /// Shared by every snapshot, since it does not change until the disk is replaced.
    pub info: Arc<DiskInfo>,
    /// `None` until two samples exist to compute a delta from.
    pub activity: Option<DiskActivity>,
    /// Only those that are mounted. One that spans several disks is in each of them.
    pub volumes: Vec<Volume>,
    pub history: Lines<DiskMetric>,
}

impl Disk {
    /// How full its volumes are, all together. `None` if none is mounted.
    pub fn space_percent(&self) -> Option<f32> {
        let spaces = self.volumes.iter().filter_map(|volume| volume.space);
        let (used, total) = spaces.fold((0, 0), |(used, total), space| {
            (used + space.used, total + space.total)
        });
        percent(used, total)
    }
}

/// What a disk's chart can show. Settings save it, so rename one only with
/// `#[serde(alias = "...")]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DiskMetric {
    Busy,
    Space,
    /// [`DiskSnapshot::pressure`], so it is the same for every disk.
    Waiting,
}

impl Metric for DiskMetric {
    const ALL: &'static [Self] = &[Self::Busy, Self::Space, Self::Waiting];
}

/// What a disk is.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DiskInfo {
    /// The kernel's, such as "nvme0n1". Another disk may have it after a restart.
    pub name: String,
    pub model: Option<String>,
    /// In bytes.
    pub size: u64,
    /// `None` if unknown: most USB sticks claim to have spinning platters.
    pub kind: Option<DiskKind>,
    pub connection: Option<DiskConnection>,
    pub removable: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiskKind {
    Ssd,
    HardDisk,
}

impl DiskKind {
    pub const ALL: [Self; 2] = [Self::Ssd, Self::HardDisk];

    /// It is also how recordings store it, so never change one.
    pub fn label(self) -> &'static str {
        match self {
            Self::Ssd => "SSD",
            Self::HardDisk => "Hard disk",
        }
    }

    pub fn from_label(label: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.label() == label)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiskConnection {
    Nvme,
    Sata,
    Scsi,
    Usb,
    /// A memory card, or storage soldered to the board that works like one.
    Mmc,
    /// Provided by a virtual machine.
    Virtual,
}

impl DiskConnection {
    pub const ALL: [Self; 6] = [
        Self::Nvme,
        Self::Sata,
        Self::Scsi,
        Self::Usb,
        Self::Mmc,
        Self::Virtual,
    ];

    /// It is also how recordings store it, so never change one.
    pub fn label(self) -> &'static str {
        match self {
            Self::Nvme => "NVMe",
            Self::Sata => "SATA",
            Self::Scsi => "SCSI",
            Self::Usb => "USB",
            Self::Mmc => "MMC",
            Self::Virtual => "Virtual",
        }
    }

    pub fn from_label(label: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|connection| connection.label() == label)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DiskActivity {
    /// How much of the time it had anything to do, in percent. An SSD works on many requests at
    /// once, so at 100% it may still have speed to spare.
    pub busy: f32,
    pub reads: DiskTraffic,
    pub writes: DiskTraffic,
    /// How many requests were waiting or being served, on average.
    pub queue: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DiskTraffic {
    /// Per second.
    pub bytes: u64,
    /// Per second.
    pub requests: f32,
    /// How long each request took on average, in milliseconds. `None` if there was none.
    pub latency: Option<f32>,
}

/// A mounted filesystem.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Volume {
    /// The shortest one, if it is mounted in several places.
    pub mount_point: String,
    /// Such as "ext4".
    pub filesystem: String,
    pub space: Option<VolumeSpace>,
}

/// In bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VolumeSpace {
    pub used: u64,
    /// What this user may still fill. Some filesystems keep a part for root.
    pub available: u64,
    pub total: u64,
}

/// What only solid-state disks have, in the same order as in [`DiskSnapshot`].
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SsdSnapshot {
    pub ssds: Vec<Ssd>,
}

impl SsdSnapshot {
    /// How far apart the snapshots are, and so the samples of [`Ssd::temperatures`]. Reading the
    /// temperature is a command to the disk, so this also lets it rest.
    pub const EVERY: Duration = Duration::from_secs(5);

    /// What goes in a [`SensorHistory`] for this moment.
    pub fn measured_temperatures(&self) -> Vec<(Arc<SsdInfo>, f32)> {
        let measured = |ssd: &Ssd| Some((ssd.info.clone(), ssd.temperature_celsius?));
        self.ssds.iter().filter_map(measured).collect()
    }

    pub fn set_temperatures(&mut self, history: &SensorHistory<SsdInfo>) {
        for ssd in &mut self.ssds {
            ssd.temperatures = history.of(&ssd.info);
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Ssd {
    /// Shared by every snapshot, since it does not change until the disk is replaced.
    pub info: Arc<SsdInfo>,
    pub temperature_celsius: Option<f32>,
    /// One for every [`SsdSnapshot::EVERY`].
    pub temperatures: SensorSamples,
    /// `None` also for one that is not connected through PCIe.
    pub pcie: Option<PcieLinks>,
    pub health: Option<SsdHealth>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct SsdInfo {
    /// The same as [`DiskInfo::name`].
    pub name: String,
    pub firmware: Option<String>,
    /// Where it starts to slow down or to be at risk.
    pub temperature_limit_celsius: Option<f32>,
}

/// What the disk says about its own condition, known as SMART.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SsdHealth {
    /// When the disk was asked, which may be minutes before the snapshot.
    pub updated: Option<Timestamp>,
    /// Empty if all is well.
    pub warnings: Vec<SsdWarning>,
    /// How much of the life that its maker expects is spent, in percent. It may exceed 100.
    pub wear: Option<f32>,
    /// How much is left of the space that replaces worn out cells, in percent.
    pub spare: Option<f32>,
    /// In its whole life, in bytes.
    pub read: Option<u64>,
    pub written: Option<u64>,
    pub hours_on: Option<u64>,
    pub power_cycles: Option<u64>,
    /// Times that it lost power without notice.
    pub unsafe_shutdowns: Option<u64>,
    /// Times that data was damaged beyond repair.
    pub media_errors: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SsdWarning {
    LowSpare,
    Temperature,
    Degraded,
    ReadOnly,
    /// What protects the data in its cache from a power cut has failed.
    CacheBackup,
    /// It expects to fail soon and does not say why.
    Failing,
    /// One that this app does not know.
    Other,
}

impl SsdWarning {
    pub const ALL: [Self; 7] = [
        Self::LowSpare,
        Self::Temperature,
        Self::Degraded,
        Self::ReadOnly,
        Self::CacheBackup,
        Self::Failing,
        Self::Other,
    ];

    /// How recordings store it, so never change one.
    pub fn code(self) -> &'static str {
        match self {
            Self::LowSpare => "spare",
            Self::Temperature => "temperature",
            Self::Degraded => "degraded",
            Self::ReadOnly => "read-only",
            Self::CacheBackup => "cache-backup",
            Self::Failing => "failing",
            Self::Other => "other",
        }
    }

    pub fn from_code(code: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|warning| warning.code() == code)
    }
}

/// The apps that are open, busiest first. Not what runs in the background, nor the desktop itself.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AppListSnapshot {
    pub apps: Vec<AppInfo>,
}

/// What an app uses, with all of its processes together. `None` is what the machine does not report,
/// or what needs two samples to compute a delta from.
#[derive(Debug, Clone, PartialEq)]
pub struct AppInfo {
    /// Such as "org.gnome.Nautilus". The same every time it is opened.
    pub id: Arc<str>,
    pub name: Arc<str>,
    pub processes: u32,
    /// Of each process, in order. What they use is in the [`ProcessListSnapshot`]. `None` in old
    /// recordings, which lack them.
    pub pids: Option<Vec<u32>>,
    /// Percentage of one core, so it can exceed 100.
    pub cpu: Option<f32>,
    /// In bytes, without copies of files that are given back when needed.
    pub memory: Option<u64>,
    /// How busy it keeps the engine of a graphics card that it uses the most, in percent.
    pub gpu: Option<f32>,
    pub network: Option<NetworkRates>,
    /// What it takes to act on it. Not recorded, so an app of the past never has it.
    pub live: Option<LiveApp>,
}

/// In bytes per second.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct NetworkRates {
    pub received: u64,
    pub sent: u64,
}

impl NetworkRates {
    /// What goes through in either direction.
    pub fn both(self) -> u64 {
        self.received.saturating_add(self.sent)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveApp {
    /// The PID and the [start time](LiveProcess::start_time) of each process.
    pub processes: Vec<(u32, u64)>,
    /// Whether every process is stopped.
    pub paused: bool,
}

/// The machine as a whole: what it is, how long it has been on, and what is plugged into it that no
/// other snapshot describes. `None` is what the machine does not report.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SystemSnapshot {
    /// Shared by every snapshot, since it does not change until the machine restarts.
    pub info: Arc<SystemInfo>,
    /// How long it had been on, in seconds.
    pub uptime: Option<u64>,
    pub load: Option<LoadAverage>,
    pub displays: Vec<Display>,
    /// Those that power the machine, and not those of a wireless mouse.
    pub batteries: Vec<Battery>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SystemInfo {
    pub host_name: Option<String>,
    /// Such as "Fedora Linux 45 (Workstation Edition)".
    pub os: Option<String>,
    pub kernel: Option<String>,
    /// Such as "x86_64".
    pub architecture: Option<String>,
    /// Such as "GNOME".
    pub desktop: Option<String>,
    /// Such as "Wayland".
    pub session: Option<String>,
    pub chassis: Option<Chassis>,
    /// Who made the machine and what they call it. For one built from parts, it is the motherboard.
    pub model: Option<String>,
    pub board: Option<String>,
    pub board_vendor: Option<String>,
    pub board_model: Option<String>,
    pub board_version: Option<String>,
    pub sys_vendor: Option<String>,
    pub product_name: Option<String>,
    pub product_version: Option<String>,
    pub product_family: Option<String>,
    pub chassis_vendor: Option<String>,
    pub chassis_version: Option<String>,
    pub chipset: Option<String>,
    pub pci_devices_count: Option<u32>,
    pub firmware: FirmwareInfo,
}

/// What starts the machine, also known as its BIOS.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FirmwareInfo {
    pub vendor: Option<String>,
    pub version: Option<String>,
    pub release: Option<String>,
    /// Such as "2023-10-16".
    pub date: Option<String>,
    pub uefi: bool,
    /// Whether it only starts systems that are signed. `None` also without UEFI.
    pub secure_boot: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Chassis {
    Desktop,
    Laptop,
    Tablet,
    Server,
    /// Provided by a hypervisor.
    VirtualMachine,
}

impl Chassis {
    pub const ALL: [Self; 5] = [
        Self::Desktop,
        Self::Laptop,
        Self::Tablet,
        Self::Server,
        Self::VirtualMachine,
    ];

    /// It is also how recordings store it, so never change one.
    pub fn label(self) -> &'static str {
        match self {
            Self::Desktop => "Desktop",
            Self::Laptop => "Laptop",
            Self::Tablet => "Tablet",
            Self::Server => "Server",
            Self::VirtualMachine => "Virtual machine",
        }
    }

    pub fn from_label(label: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|chassis| chassis.label() == label)
    }
}

/// How many threads were running or waiting for a disk, on average, in the last minutes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LoadAverage {
    pub one: f32,
    pub five: f32,
    pub fifteen: f32,
}

/// A screen that is connected.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Display {
    /// Where it is plugged in, such as "HDMI-A-1".
    pub connector: String,
    pub name: Option<String>,
    /// The one it is made for, in pixels. It may be used with another one.
    pub resolution: Option<(u32, u32)>,
    pub diagonal_inches: Option<f32>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Battery {
    /// Such as "BAT0".
    pub name: String,
    /// In percent.
    pub charge: Option<f32>,
    pub state: Option<BatteryState>,
    /// How much it can hold of what it could when it was new, in percent.
    pub health: Option<f32>,
    pub cycles: Option<u32>,
    /// How fast it is charged or, if the machine runs on it, what the whole machine uses.
    pub power_watts: Option<f32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BatteryState {
    Charging,
    Discharging,
    Full,
    /// Plugged in, but kept from charging any further.
    Holding,
}

impl BatteryState {
    pub const ALL: [Self; 4] = [Self::Charging, Self::Discharging, Self::Full, Self::Holding];

    /// It is also how recordings store it, so never change one.
    pub fn label(self) -> &'static str {
        match self {
            Self::Charging => "Charging",
            Self::Discharging => "On battery",
            Self::Full => "Full",
            Self::Holding => "Plugged in",
        }
    }

    pub fn from_label(label: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|state| state.label() == label)
    }
}

/// How the machine is connected to others.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct NetworkSnapshot {
    /// Without the one that the machine talks to itself through. Real ones first.
    pub adapters: Vec<NetworkAdapter>,
    /// Folders of other machines that are mounted on this one.
    pub shares: Vec<NetworkShare>,
    /// How many samples have ever been added to the charts, including those dropped since.
    pub history_end: u64,
}

impl NetworkSnapshot {
    /// What goes in a [`NetworkHistory`] for this moment.
    pub fn measured(&self) -> Vec<(Arc<NetworkAdapterInfo>, NetworkRates)> {
        let measured = |adapter: &NetworkAdapter| Some((adapter.info.clone(), adapter.rates?));
        self.adapters.iter().filter_map(measured).collect()
    }

    pub fn set_history(&mut self, history: &NetworkHistory) {
        for adapter in &mut self.adapters {
            adapter.chart = history.chart(&adapter.info);
        }
        self.history_end = history.end();
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct NetworkAdapter {
    /// Shared by every snapshot, since it does not change until the adapter is replaced.
    pub info: Arc<NetworkAdapterInfo>,
    pub connected: bool,
    /// The speed agreed on with the other end, in Mbit/s.
    pub link_mbps: Option<u32>,
    /// Those that others can reach it by: not those that only work on the same cable.
    pub addresses: Vec<IpAddr>,
    /// `None` until two samples exist to compute a delta from.
    pub rates: Option<NetworkRates>,
    /// Since the adapter appeared, which is mostly when the machine started.
    pub total: Option<NetworkTotal>,
    pub chart: TrafficChart,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NetworkAdapterInfo {
    /// The system's, such as "enp34s0" or, on Windows, "Ethernet".
    pub name: String,
    /// Only a real one has it.
    pub model: Option<String>,
    pub kind: AdapterKind,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum AdapterKind {
    Wired,
    Wireless,
    /// Through a phone network.
    Mobile,
    /// Such as a VPN.
    Tunnel,
    /// Joins others, such as those of containers.
    Bridge,
    /// Any other that is not a piece of hardware.
    #[default]
    Virtual,
}

impl AdapterKind {
    pub const ALL: [Self; 6] = [
        Self::Wired,
        Self::Wireless,
        Self::Mobile,
        Self::Tunnel,
        Self::Bridge,
        Self::Virtual,
    ];

    /// It is also how recordings store it, so never change one.
    pub fn label(self) -> &'static str {
        match self {
            Self::Wired => "Wired",
            Self::Wireless => "Wi-Fi",
            Self::Mobile => "Mobile",
            Self::Tunnel => "VPN",
            Self::Bridge => "Bridge",
            Self::Virtual => "Virtual",
        }
    }

    pub fn from_label(label: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.label() == label)
    }

    /// Whether it only connects programs of this machine, such as containers.
    pub fn is_internal(self) -> bool {
        matches!(self, Self::Bridge | Self::Virtual)
    }
}

/// In bytes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct NetworkTotal {
    pub received: u64,
    pub sent: u64,
}

impl NetworkTotal {
    /// What went through in either direction.
    pub fn both(self) -> u64 {
        self.received.saturating_add(self.sent)
    }
}

impl std::ops::Add for NetworkTotal {
    type Output = Self;

    fn add(self, other: Self) -> Self {
        Self {
            received: self.received.saturating_add(other.received),
            sent: self.sent.saturating_add(other.sent),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetworkShare {
    /// Such as "nas:/media".
    pub source: String,
    /// The space is `None` also while the other machine does not answer.
    pub volume: Volume,
}

/// Processes, busiest first.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ProcessListSnapshot {
    pub processes: Vec<ProcessInfo>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ProcessInfo {
    pub pid: u32,
    pub name: Arc<str>,
    /// The PID of the process that started it, or of the one that took it over. It may not be
    /// listed: the first ones have 0. `None` in old recordings, which lack it.
    pub parent: Option<u32>,
    /// Percentage of one core, so it can exceed 100. `None` until a delta is available.
    pub cpu: Option<f32>,
    /// Includes what it shares with others, so it counts once for each of them.
    pub rss_bytes: u64,
    /// Only what is its own, without files and shared memory, so that processes can be added up.
    /// `None` in old recordings, which lack it.
    pub own_bytes: Option<u64>,
    pub state: ProcessState,
    /// What it takes to act on it. Not recorded, so a process of the past never has it.
    pub live: Option<LiveProcess>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LiveProcess {
    /// In clock ticks since the machine started. Tells it from others that get the same PID.
    pub start_time: u64,
}

/// The PIDs of `root` and of everything it started, directly or not, parents before children.
/// `parents` has the PID and the parent's PID of every process.
pub fn process_tree(root: u32, parents: impl IntoIterator<Item = (u32, u32)>) -> Vec<u32> {
    let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
    // Without the root, and removed below, so that no process is there twice: each is read at a
    // different time, and PIDs may change hands meanwhile.
    for (pid, parent) in parents.into_iter().filter(|(pid, _)| *pid != root) {
        children.entry(parent).or_default().push(pid);
    }
    let mut tree = vec![root];
    let mut next = 0;
    while let Some(parent) = tree.get(next) {
        tree.extend(children.remove(parent).unwrap_or_default());
        next += 1;
    }
    tree
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcessState {
    Running,
    Sleeping,
    DiskSleep,
    Stopped,
    Zombie,
    Idle,
    Other(char),
}

impl ProcessState {
    /// From the letter the kernel uses, as in `ps`.
    pub fn from_letter(letter: char) -> Self {
        match letter {
            'R' => Self::Running,
            'S' => Self::Sleeping,
            'D' => Self::DiskSleep,
            'T' | 't' => Self::Stopped,
            'Z' => Self::Zombie,
            'I' => Self::Idle,
            other => Self::Other(other),
        }
    }
}

/// What Docker has on this machine. The lists are `None` if they could not be loaded, such as while
/// it is not running.
#[derive(Debug, Clone, PartialEq)]
pub struct DockerSnapshot {
    pub status: DockerStatus,
    /// Also those that are not running. The newest come first, and so do those of the images.
    pub containers: Option<Vec<ContainerInfo>>,
    pub images: Option<Vec<ImageInfo>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DockerStatus {
    NotInstalled,
    /// Installed, but its service is stopped.
    NotRunning,
    /// It runs, but this user may not use it.
    Denied,
    /// It is there, but it does not answer as expected.
    Unreachable,
    Running,
}

/// `None` is what is not measured because it is not running, or what needs two samples to compute a
/// delta from.
#[derive(Debug, Clone, PartialEq)]
pub struct ContainerInfo {
    /// The start of its ID, as Docker shows it.
    pub id: Arc<str>,
    pub name: Arc<str>,
    /// The name of its image, or the ID if the name is of another image by now.
    pub image: Arc<str>,
    /// Like [`ImageInfo::id`].
    pub image_id: Arc<str>,
    pub state: ContainerState,
    /// In the words of Docker, such as "Up 2 days (healthy)" or "Exited (0) 4 weeks ago".
    pub status: Arc<str>,
    /// Percentage of one core, so it can exceed 100.
    pub cpu: Option<f32>,
    /// In bytes, without copies of files that are given back when needed.
    pub memory: Option<u64>,
    /// What it takes to act on it. Not recorded, so a container of the past never has it.
    pub live: Option<LiveContainer>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveContainer {
    /// All of it.
    pub id: Arc<str>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContainerState {
    /// It has never run.
    Created,
    Running,
    Paused,
    /// Between two attempts to run it.
    Restarting,
    Exited,
    Removing,
    /// Docker failed to remove it.
    Dead,
    /// One that this app does not know.
    Other,
}

impl ContainerState {
    /// Whether it has processes, even if they are paused.
    pub fn is_up(self) -> bool {
        matches!(self, Self::Running | Self::Paused | Self::Restarting)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageInfo {
    /// The start of its ID, as Docker shows it.
    pub id: Arc<str>,
    /// Its names, such as "postgres:17-alpine". There may be none.
    pub tags: Vec<Arc<str>>,
    /// In bytes. It may share some of them with others.
    pub size: u64,
    /// What it takes to run it. Not recorded, so an image of the past never has it.
    pub live: Option<LiveImage>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveImage {
    /// What Docker finds it by: a name or, without any, all of its ID.
    pub reference: Arc<str>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_process_tree_has_parents_before_children() {
        let parents = [(5, 3), (3, 2), (4, 2), (2, 1), (9, 1), (1, 0)];
        assert_eq!(process_tree(2, parents), [2, 3, 4, 5]);
        assert_eq!(process_tree(9, parents), [9]);
        assert_eq!(process_tree(1, [(1, 2), (2, 1)]), [1, 2]);
    }

    #[test]
    fn knows_the_generations_of_pcie() {
        let generation = |speed| PcieLink { speed, lanes: 16 }.generation();
        assert_eq!(generation(2.5), Some(1));
        assert_eq!(generation(16.), Some(4));
        assert_eq!(generation(3.), None);
    }

    #[test]
    fn the_space_of_a_disk_is_that_of_its_volumes() {
        let volume = |space: Option<(u64, u64)>| Volume {
            mount_point: "/".into(),
            filesystem: "ext4".into(),
            space: space.map(|(used, total)| VolumeSpace {
                used,
                available: total - used,
                total,
            }),
        };
        let mut disk = Disk::default();
        assert_eq!(disk.space_percent(), None);
        disk.volumes = vec![volume(None)];
        assert_eq!(disk.space_percent(), None);
        disk.volumes.push(volume(Some((10, 100))));
        disk.volumes.push(volume(Some((90, 300))));
        assert_eq!(disk.space_percent(), Some(25.));
    }

    #[test]
    fn the_breakdown_adds_up_to_the_total() {
        let mut memory = MemorySnapshot {
            total: 100,
            cached: 20,
            details: Some(MemoryDetails {
                free: 5,
                anonymous: 40,
                shared: 4,
                buffers: 1,
                slab_reclaimable: 3,
                slab_unreclaimable: 2,
                page_tables: 2,
                kernel_stacks: 1,
                ..Default::default()
            }),
            compressed: Some(CompressedMemory {
                original: 30,
                stored: 10,
            }),
            ..Default::default()
        };
        let expected = MemoryBreakdown {
            apps: 44,
            compressed: Some(10),
            kernel: 5,
            other: 16,
            cache: 20,
            free: 5,
        };
        assert_eq!(memory.breakdown(), Some(expected));

        memory.compressed = None;
        let without = memory.breakdown().unwrap();
        assert_eq!((without.compressed, without.other), (None, 26));
        memory.details = None;
        assert_eq!(memory.breakdown(), None);
    }
}
