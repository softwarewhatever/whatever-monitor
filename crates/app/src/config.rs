use std::{cmp::Ordering, collections::BTreeSet};

use gpui::{App, Global};
use monitor_core::{DiskMetric, GpuMetric, MemoryMetric, NetworkMetric, TrafficSpan};
use monitor_design::Appearance;
use serde::{Deserialize, Serialize};

use crate::{board::Board, layout::Layout, selection::Selection};

/// User preferences, including what each page shows. Lives on the UI thread as a GPUI global, so
/// reading it takes no lock.
///
/// All of it is saved by the [`persister`](crate::persister), which says what that asks of a setting.
/// So everything the user chooses belongs here and not in a view, as plain data, and changes only
/// through [`AppConfig::update`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AppConfig {
    pub appearance: Appearance,
    /// Measured values glide to each new sample instead of jumping.
    pub smooth_slides: bool,
    /// Shows this app's own frame rate, frame times and resource use.
    pub show_fps: bool,
    /// The sidebar shows a small chart for each page that has one, if there is room. Otherwise, it
    /// only has icons and labels.
    pub expanded_sidebar: bool,
    pub history: HistoryConfig,
    pub layout: Layout,
    /// What the page called Expressiveness shows.
    pub board: Board,
    pub system: SystemConfig,
    pub cpu: CpuConfig,
    pub memory: MemoryConfig,
    pub gpu: GpuConfig,
    pub disks: DisksConfig,
    pub network: NetworkConfig,
    pub apps: AppsConfig,
    pub processes: ProcessesConfig,
    pub docker: DockerConfig,
    pub failures: FailuresConfig,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryConfig {
    /// Saves everything measured to disk. Collectors then run even if no view needs them.
    pub record: bool,
    /// Shows the bar to go back in time.
    pub time_bar: bool,
    /// How much time the time bar shows at once.
    pub span: TimeSpan,
    /// Shows along the time bar how busy the CPU was.
    pub activity: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TimeSpan {
    TenMinutes,
    Hour,
    Day,
}

/// What the page about the whole computer shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SystemConfig {
    /// Shows its name, what runs on it, and for how long it has been on.
    pub overview: bool,
    /// Shows a gauge for each main part.
    pub usage: bool,
    pub hardware: bool,
    /// Shows each disk with its volumes, and the folders of other computers.
    pub storage: bool,
    pub network: bool,
    /// Also shows the network adapters that only connect programs of this computer, such as those of
    /// containers.
    pub virtual_adapters: bool,
}

/// What the CPU page shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CpuConfig {
    pub chart: ChartConfig,
    pub mode: CpuChartMode,
    /// Shows a chart of its temperature.
    pub temperature: bool,
    /// Shows a bar for each core.
    pub core_bars: bool,
    /// Says which cores are in deep sleep, in place of their clock.
    pub sleep: bool,
}

/// What the memory page shows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryConfig {
    pub tab: MemoryTab,
    pub chart: ChartConfig,
    /// What the chart shows.
    pub metrics: Selection<MemoryMetric>,
    /// Shows the detailed readings, such as faults, swapping and the modules.
    pub advanced: bool,
    pub apps: MemoryAppsConfig,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MemoryTab {
    /// The memory as a whole.
    Overview,
    /// Which apps and processes use it.
    Apps,
}

/// How the list of what uses the memory is shown.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryAppsConfig {
    /// Also lists the apps that use little, when there are many.
    pub small: bool,
    /// Lists the processes that belong to no app.
    pub background: bool,
    /// The IDs of the apps whose processes are listed under them. They may not be open.
    pub unfolded: BTreeSet<String>,
    pub order: Order<MemoryAppColumn>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MemoryAppColumn {
    Name,
    Memory,
}

impl MemoryAppsConfig {
    /// Lists the processes of an app, or hides them again.
    pub fn fold(&mut self, id: &str) {
        if !self.unfolded.remove(id) {
            self.unfolded.insert(id.to_owned());
        }
    }
}

impl Column for MemoryAppColumn {
    fn starts_descending(self) -> bool {
        self == Self::Memory
    }
}

/// What the GPU page shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct GpuConfig {
    /// Which graphics card, counting from zero.
    pub selected: usize,
    pub chart: ChartConfig,
    /// What the chart shows.
    pub metrics: Selection<GpuMetric>,
    /// Shows a chart of its temperature, if it has a sensor.
    pub temperature: bool,
    /// Shows a bar for each part of the card, such as 3D and video.
    pub engines: bool,
    /// Shows its connection and what it is.
    pub details: bool,
}

/// What the disks page shows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DisksConfig {
    /// Which disk, by its name. Not by its position, since plugging one in may move the others.
    /// Without it, the first one.
    pub selected: Option<String>,
    pub chart: ChartConfig,
    /// What the chart shows.
    pub metrics: Selection<DiskMetric>,
    /// Shows a chart of its temperature, if it is a solid-state disk.
    pub temperature: bool,
    /// Shows how full each volume is.
    pub volumes: bool,
    /// Shows how many requests it gets and how long they take.
    pub details: bool,
    /// Shows the condition of a solid-state disk.
    pub health: bool,
}

/// What the network page shows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetworkConfig {
    /// Which adapter, by its name. Without it, the first one that is connected.
    pub selected: Option<String>,
    pub chart: ChartConfig,
    /// What the chart shows.
    pub metrics: Selection<NetworkMetric>,
    /// Shows how much went through in the past, or how to have it counted.
    pub history: bool,
    /// How the past is divided.
    pub span: TrafficSpan,
    /// Shows its speed, addresses and totals.
    pub details: bool,
    /// Also offers the adapters that only connect programs of this computer, such as those of
    /// containers.
    pub virtual_adapters: bool,
}

/// How the list of apps is shown.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppsConfig {
    /// Optional column, which also needs room. So does the next one.
    pub gpu: bool,
    /// Two columns: what is received and what is sent.
    pub network: bool,
    /// Offers to end, pause and resume an app when it is clicked.
    pub controls: bool,
    /// The IDs of the apps whose processes are listed under them. They may not be open.
    pub unfolded: BTreeSet<String>,
    pub order: Order<AppColumn>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AppColumn {
    Name,
    Cpu,
    Memory,
    Gpu,
    Received,
    Sent,
}

impl AppsConfig {
    /// Lists the processes of an app, or hides them again.
    pub fn fold(&mut self, id: &str) {
        if !self.unfolded.remove(id) {
            self.unfolded.insert(id.to_owned());
        }
    }
}

impl Column for AppColumn {
    fn starts_descending(self) -> bool {
        self != Self::Name
    }
}

/// How the process list is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessesConfig {
    /// Optional column, which also needs room. So does the next one.
    pub pid: bool,
    pub state: bool,
    /// Lists each process under the one that started it. What is folded is not saved, since PIDs
    /// change.
    pub tree: bool,
    /// Shows the field to search by name or PID. What is searched for is not saved.
    pub search: bool,
    /// Offers to end, pause and resume a process when it is clicked.
    pub controls: bool,
    pub order: ProcessOrder,
}

pub type ProcessOrder = Order<ProcessColumn>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ProcessColumn {
    Pid,
    Name,
    State,
    Cpu,
    Memory,
}

impl Column for ProcessColumn {
    fn starts_descending(self) -> bool {
        matches!(self, Self::Cpu | Self::Memory)
    }
}

/// What the page about Docker shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DockerConfig {
    /// Lists also the containers that are not running.
    pub stopped: bool,
    /// Lists the images under the containers.
    pub images: bool,
    /// Offers to run and stop a container or an image when it is clicked.
    pub controls: bool,
    pub container_order: Order<ContainerColumn>,
    pub image_order: Order<ImageColumn>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ContainerColumn {
    Name,
    Cpu,
    Memory,
}

impl Column for ContainerColumn {
    fn starts_descending(self) -> bool {
        self != Self::Name
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ImageColumn {
    Name,
    Size,
}

impl Column for ImageColumn {
    fn starts_descending(self) -> bool {
        self == Self::Size
    }
}

/// A column of a list, which the list can be ordered by.
pub trait Column: Copy + PartialEq {
    /// Whether choosing it puts the largest first: what uses the most, but not names and IDs.
    fn starts_descending(self) -> bool;
}

/// What a list is ordered by.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Order<C> {
    pub by: C,
    pub descending: bool,
}

impl<C: Column> Order<C> {
    pub fn by(column: C) -> Self {
        Self {
            by: column,
            descending: column.starts_descending(),
        }
    }

    /// Orders by `column` or, if it already does, the other way around.
    pub fn choose(&mut self, column: C) {
        if self.by == column {
            self.descending = !self.descending;
        } else {
            *self = Self::by(column);
        }
    }

    /// `None` if the list is ordered by something else.
    pub fn descending_by(&self, column: C) -> Option<bool> {
        (self.by == column).then_some(self.descending)
    }

    /// Turns the ordering of two values around if the order is descending.
    pub fn directed(&self, ascending: Ordering) -> Ordering {
        if self.descending {
            ascending.reverse()
        } else {
            ascending
        }
    }

    /// Orders two values that may not have been measured. That is not zero, so such a value goes
    /// last, whatever the direction.
    pub fn measured<T>(
        &self,
        a: Option<T>,
        b: Option<T>,
        compare: impl FnOnce(&T, &T) -> Ordering,
    ) -> Ordering {
        match (a, b) {
            (Some(a), Some(b)) => self.directed(compare(&a, &b)),
            (a, b) => b.is_some().cmp(&a.is_some()),
        }
    }
}

/// What the page about things that could not be loaded shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct FailuresConfig {
    /// Shows where each thing was looked for.
    pub sources: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChartConfig {
    /// The main one. The rest is also for the chart of the temperature.
    pub shown: bool,
    /// Shows lines at round values and moments, with labels.
    pub grid: bool,
    /// Marks each real sample with a dot.
    pub dots: bool,
}

impl Default for ChartConfig {
    fn default() -> Self {
        Self {
            shown: true,
            grid: true,
            dots: true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CpuChartMode {
    /// One line for the whole CPU.
    Overall,
    /// One line for each core, all in the same chart.
    PerCore,
    /// A small chart for each core.
    CoreCharts,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            appearance: Appearance::default(),
            smooth_slides: true,
            show_fps: false,
            expanded_sidebar: true,
            history: HistoryConfig {
                record: true,
                time_bar: true,
                span: TimeSpan::TenMinutes,
                activity: true,
            },
            layout: Layout::default(),
            board: Board::default(),
            system: SystemConfig {
                overview: true,
                usage: true,
                hardware: true,
                storage: true,
                network: true,
                virtual_adapters: false,
            },
            cpu: CpuConfig {
                chart: ChartConfig::default(),
                mode: CpuChartMode::Overall,
                temperature: true,
                core_bars: true,
                sleep: true,
            },
            memory: MemoryConfig {
                tab: MemoryTab::Overview,
                chart: ChartConfig::default(),
                metrics: Selection::only(MemoryMetric::Ram),
                advanced: false,
                apps: MemoryAppsConfig {
                    small: false,
                    background: false,
                    unfolded: BTreeSet::new(),
                    order: Order::by(MemoryAppColumn::Memory),
                },
            },
            gpu: GpuConfig {
                selected: 0,
                chart: ChartConfig::default(),
                metrics: Selection::only(GpuMetric::Usage),
                temperature: true,
                engines: true,
                details: true,
            },
            disks: DisksConfig {
                selected: None,
                chart: ChartConfig::default(),
                metrics: Selection::only(DiskMetric::Busy),
                temperature: true,
                volumes: true,
                details: true,
                health: true,
            },
            network: NetworkConfig {
                selected: None,
                chart: ChartConfig::default(),
                metrics: Selection::all(),
                history: true,
                span: TrafficSpan::Days,
                details: true,
                virtual_adapters: false,
            },
            apps: AppsConfig {
                gpu: true,
                network: true,
                controls: true,
                unfolded: BTreeSet::new(),
                order: Order::by(AppColumn::Cpu),
            },
            processes: ProcessesConfig {
                pid: true,
                state: true,
                tree: false,
                search: true,
                controls: true,
                order: ProcessOrder::by(ProcessColumn::Cpu),
            },
            docker: DockerConfig {
                stopped: true,
                images: true,
                controls: true,
                container_order: Order::by(ContainerColumn::Cpu),
                image_order: Order::by(ImageColumn::Name),
            },
            failures: FailuresConfig { sources: true },
        }
    }
}

impl Global for AppConfig {}

impl AppConfig {
    /// Starts with `config`: the saved one, or the default.
    pub fn init(config: Self, cx: &mut App) {
        config.apply(cx);
    }

    pub fn update(cx: &mut App, change: impl FnOnce(&mut Self)) {
        let mut config = cx.global::<Self>().clone();
        change(&mut config);
        config.apply(cx);
    }

    fn apply(self, cx: &mut App) {
        monitor_design::set_appearance(self.appearance, cx);
        monitor_design::set_smooth_slides(self.smooth_slides, cx);
        cx.set_global(self);
    }
}
