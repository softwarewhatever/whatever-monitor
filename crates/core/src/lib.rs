//! Platform- and UI-independent core: collectors, their runner, and the snapshots they produce.

mod cadence;
mod engine;
mod failure;
mod gate;
mod history;
mod record;
mod recordings;
mod snapshot;
mod topic;
mod traffic;

pub use cadence::{Cadence, Step};
pub use engine::{Engine, WakeReceiver};
pub use failure::{
    CollectorFailures, Failure, FailureCause, FailureLog, LoadFailure, LoadFailureCollector,
    LoadFailureRegister, LoadFailureSnapshot,
};
pub use gate::SubscriptionGuard;
pub use history::{
    CpuHistory, DiskHistory, GpuHistory, History, Lines, Measured, MemoryHistory, Metric,
    NetworkHistory, TemperatureHistory, Temperatures,
};
pub use record::{Decoder, Encoder, Recordable, Timestamp};
pub use snapshot::{
    AdapterKind, AppInfo, AppListSnapshot, Battery, BatteryState, Chassis, CompressedMemory,
    ContainerInfo, ContainerState, CoreClock, CoreHistory, CoreUsage, CpuInfo, CpuSensors,
    CpuSnapshot, CpuUsage, Disk, DiskActivity, DiskConnection, DiskInfo, DiskKind, DiskMetric,
    DiskSnapshot, DiskTraffic, Display, DockerSnapshot, DockerStatus, FirmwareInfo, Gpu, GpuClocks,
    GpuEngines, GpuInfo, GpuMemory, GpuMetric, GpuReadings, GpuSnapshot, ImageInfo, LiveApp,
    LiveContainer, LiveImage, LiveProcess, LoadAverage, MemoryBreakdown, MemoryDetails, MemoryInfo,
    MemoryMetric, MemoryModule, MemoryRates, MemorySnapshot, MemoryTimings, NetworkAdapter,
    NetworkAdapterInfo, NetworkRates, NetworkShare, NetworkSnapshot, NetworkTotal, PcieLink,
    PcieLinks, Pressure, ProcessInfo, ProcessListSnapshot, ProcessState, Ssd, SsdHealth, SsdInfo,
    SsdSnapshot, SsdWarning, SystemInfo, SystemSnapshot, VideoUsage, Volume, VolumeSpace, VramKind,
    process_tree,
};
pub use topic::TopicHandle;
pub use traffic::{
    AdapterTraffic, KeeperStatus, NetworkMetric, TrafficChart, TrafficHistorySnapshot,
    TrafficKeeper, TrafficMeter, TrafficPeriod, TrafficRateAdapter, TrafficSpan,
};

use std::time::Duration;

/// A source of telemetry. Each collector runs on its own thread, and only while its topic has
/// subscribers.
///
/// It must also be a [`LoadFailure`], so that what it cannot load is shown and not swallowed.
pub trait Collector: LoadFailure + Send + 'static {
    /// [`Recordable`], so that everything the app shows can also be shown for a past moment.
    type Output: Recordable;

    /// Delay before the next [`Collector::collect`]. Read again after every collection.
    fn interval(&self) -> Duration;

    fn collect(&mut self) -> Self::Output;
}
