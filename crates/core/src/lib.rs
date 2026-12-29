//! Platform- and UI-independent core: collectors, their runner, and the snapshots they produce.

mod cadence;
mod control;
mod engine;
mod failure;
mod gate;
mod history;
mod long_charts;
mod record;
mod recordings;
mod snapshot;
mod sources;
mod topic;
mod traffic;

pub use cadence::{Cadence, Step};
pub use control::{Control, ControlFailure, ProcessAction, Reach};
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
pub use long_charts::{ChartSpan, LongCharts};
pub use record::{Decoder, Encoder, Recordable, Timestamp};
pub use snapshot::{
    AdapterKind, AppInfo, AppListSnapshot, Battery, BatteryState, Chassis, CompressedMemory,
    ContainerInfo, ContainerState, CoreClock, CoreHistory, CoreUsage, CpuCache, CpuInfo,
    CpuSensors, CpuSnapshot, CpuUsage, Disk, DiskActivity, DiskConnection, DiskInfo, DiskKind,
    DiskMetric, DiskSnapshot, DiskTraffic, Display, DockerSnapshot, DockerStatus, FirmwareInfo,
    Gpu, GpuClocks, GpuEngines, GpuInfo, GpuMemory, GpuMetric, GpuReadings, GpuSnapshot, ImageInfo,
    LiveApp, LiveContainer, LiveImage, LiveProcess, LoadAverage, MemoryBreakdown, MemoryDetails,
    MemoryInfo, MemoryMetric, MemoryModule, MemoryRates, MemorySlot, MemorySnapshot, MemoryTimings,
    NetworkAdapter, NetworkAdapterInfo, NetworkRates, NetworkShare, NetworkSnapshot, NetworkTotal,
    PcieLink, PcieLinks, Pressure, ProcessInfo, ProcessListSnapshot, ProcessState, Ssd, SsdHealth,
    SsdInfo, SsdSnapshot, SsdWarning, SystemInfo, SystemSnapshot, VideoUsage, Volume, VolumeSpace,
    VramKind, process_tree,
};
pub use sources::{
    BrokenSourceFile, DEFAULT_INTERVAL_SECS, DEFAULT_MAX_SERIES, ExternalSourcesSnapshot,
    MAX_INCLUDE_PREFIXES, MAX_INTERVAL_SECS, MAX_SERIES_PER_SOURCE, MAX_SOURCE_ID_LEN,
    MAX_SOURCE_NAME_LEN, MAX_SOURCES, MAX_WIDGET_METRICS, MAX_WIDGET_TITLE_LEN,
    MAX_WIDGETS_PER_SOURCE, MIN_INTERVAL_SECS, MetricKind, ParsedHttpUrl, SOURCE_HISTORY_LEN,
    SOURCE_PRESETS, SourceFileBody, SourceHealth, SourceMetric, SourcePreset, SourceProbeResult,
    SourceReading, SourceSpec, SourceWidget, SourcesList, StoredSource, WidgetKind, WidgetWidth,
    find_preset, humanize_metric_name, is_loopback_host, is_status_metric, slugify_source_id,
    split_metric_unit, synthesize_auto_widgets, validate_source, validate_source_fields,
    validate_source_id, validate_source_url,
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
