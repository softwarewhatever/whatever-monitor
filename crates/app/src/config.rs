use std::{cmp::Ordering, collections::BTreeSet};

use gpui::{App, Global};
use monitor_core::{ChartSpan, DiskMetric, GpuMetric, MemoryMetric, NetworkMetric, TrafficSpan};
use monitor_design::{Appearance, ChartStyle};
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
    /// How much time the charts of all pages show. What the time bar shows is in
    /// [`HistoryConfig::span`].
    pub chart_span: ChartSpan,
    /// Shows this app's own frame rate, frame times and resource use.
    pub show_fps: bool,
    /// The sidebar shows a small chart for each page that has one, if there is room. Otherwise, it
    /// only has icons and labels.
    pub expanded_sidebar: bool,
    pub servers: ServersConfig,
    pub history: HistoryConfig,
    pub layout: Layout,
    /// What the page called Expressiveness shows, of all machines.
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
    pub sources: SourcesConfig,
    pub failures: FailuresConfig,
}

/// Stable ID for the local machine entry.
pub const LOCAL_SERVER_ID: &str = "local";
/// Display name for the local machine entry in the sidebar.
pub const LOCAL_SERVER_NAME: &str = "My PC";

/// A configured remote machine reached over SSH.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteServer {
    pub id: String,
    pub name: String,
    pub address: String,
}

/// A machine shown in the sidebar, either the local machine ("My PC") or a remote server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerEntry {
    pub id: String,
    pub name: String,
    pub address: Option<String>,
    pub is_local: bool,
}

/// Which machines are configured and which one is currently selected.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "SavedServersConfig")]
pub struct ServersConfig {
    pub selected: String,
    /// Every machine stays connected and measured while the app is open, not only the selected one.
    pub keep_connected: bool,
    pub remote: Vec<RemoteServer>,
    /// The IDs of the machines whose pages the sidebar hides.
    pub collapsed: BTreeSet<String>,
}

#[derive(Deserialize)]
struct SavedServersConfig {
    selected: String,
    // `AppConfig` fills in only whole missing sections.
    #[serde(default = "keep_connected_by_default")]
    keep_connected: bool,
    remote: Vec<RemoteServer>,
    #[serde(default)]
    collapsed: BTreeSet<String>,
}

fn keep_connected_by_default() -> bool {
    ServersConfig::default().keep_connected
}

impl From<SavedServersConfig> for ServersConfig {
    fn from(saved: SavedServersConfig) -> Self {
        let mut remote: Vec<RemoteServer> = Vec::new();
        for mut server in saved.remote {
            server.address = server.address.trim().to_owned();
            if server.address.is_empty() {
                continue;
            }
            server.name = name_or_address(&server.name, &server.address);
            let invalid_id = server.id.is_empty()
                || server.id == LOCAL_SERVER_ID
                || remote.iter().any(|other| other.id == server.id);
            if invalid_id {
                server.id = next_server_id(&remote);
            }
            remote.push(server);
        }
        let mut collapsed = saved.collapsed;
        collapsed
            .retain(|id| id == LOCAL_SERVER_ID || remote.iter().any(|server| server.id == *id));
        let selected = if saved.selected == LOCAL_SERVER_ID
            || remote.iter().any(|server| server.id == saved.selected)
        {
            saved.selected
        } else {
            LOCAL_SERVER_ID.to_owned()
        };
        Self {
            selected,
            keep_connected: saved.keep_connected,
            remote,
            collapsed,
        }
    }
}

fn name_or_address(name: &str, address: &str) -> String {
    let name = name.trim();
    if name.is_empty() { address } else { name }.to_owned()
}

fn next_server_id(existing: &[RemoteServer]) -> String {
    (1..)
        .map(|n| format!("remote-{n}"))
        .find(|candidate| existing.iter().all(|server| server.id != *candidate))
        .expect("there are fewer servers than integers")
}

impl Default for ServersConfig {
    fn default() -> Self {
        Self {
            selected: LOCAL_SERVER_ID.to_owned(),
            keep_connected: true,
            remote: Vec::new(),
            collapsed: BTreeSet::new(),
        }
    }
}

impl ServersConfig {
    /// All machines in sidebar order, always starting with the local machine.
    pub fn all(&self) -> Vec<ServerEntry> {
        let local = ServerEntry {
            id: LOCAL_SERVER_ID.to_owned(),
            name: LOCAL_SERVER_NAME.to_owned(),
            address: None,
            is_local: true,
        };
        std::iter::once(local)
            .chain(self.remote.iter().map(|server| ServerEntry {
                id: server.id.clone(),
                name: server.name.clone(),
                address: Some(server.address.clone()),
                is_local: false,
            }))
            .collect()
    }

    /// Selects a machine and shows its pages in the sidebar. If it was selected already, this hides
    /// them or shows them again.
    pub fn select_or_toggle(&mut self, id: &str) {
        let was_collapsed = self.collapsed.remove(id);
        if self.selected != id {
            self.selected = id.to_owned();
        } else if !was_collapsed {
            self.collapsed.insert(id.to_owned());
        }
    }

    pub fn is_local_selected(&self) -> bool {
        self.selected == LOCAL_SERVER_ID || self.active_remote().is_none()
    }

    pub fn active_remote(&self) -> Option<&RemoteServer> {
        self.find_remote(&self.selected)
    }

    pub fn find_remote(&self, id: &str) -> Option<&RemoteServer> {
        self.remote.iter().find(|server| server.id == id)
    }

    pub fn add(&mut self, name: String, address: String) -> String {
        let address = address.trim().to_owned();
        let name = name_or_address(&name, &address);
        let id = next_server_id(&self.remote);
        self.remote.push(RemoteServer {
            id: id.clone(),
            name,
            address,
        });
        self.selected = id.clone();
        id
    }

    /// Without a name, a server is called by its address.
    pub fn rename(&mut self, id: &str, name: &str) {
        if let Some(server) = self.remote.iter_mut().find(|server| server.id == id) {
            server.name = name_or_address(name, &server.address);
        }
    }

    pub fn remove(&mut self, id: &str) {
        if id == LOCAL_SERVER_ID {
            return;
        }
        self.remote.retain(|server| server.id != id);
        // Another server may get the same ID.
        self.collapsed.remove(id);
        if self.selected == id {
            self.selected = LOCAL_SERVER_ID.to_owned();
        }
    }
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
    pub tab: SystemTab,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SystemTab {
    Overview,
    Motherboard,
}

/// What has a unit of its own, and so an axis of its own in a chart of percentages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Sensor {
    Temperature,
    Power,
}

/// What the CPU page shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CpuConfig {
    pub tab: CpuTab,
    pub chart: ChartConfig,
    pub mode: CpuChartMode,
    /// How all cores in one chart are drawn.
    pub core_style: ChartStyle,
    /// Shows a chart of its temperature.
    pub temperature: bool,
    pub temperature_style: ChartStyle,
    /// What is in the main chart too, with the axis at the right, rather than in a chart of its own.
    /// That axis has one unit, so there is only one. Read it with [`Self::beside`].
    pub beside: Option<Sensor>,
    /// Shows a chart of the power it uses.
    pub power: bool,
    pub power_style: ChartStyle,
    /// Shows a bar for each core.
    pub core_bars: bool,
    /// Says which cores are in deep sleep, in place of their clock.
    pub sleep: bool,
}

impl CpuConfig {
    /// What the main chart has beside its lines, if it is shown at all.
    pub fn beside(&self) -> Option<Sensor> {
        self.beside.filter(|sensor| match sensor {
            Sensor::Temperature => self.temperature,
            Sensor::Power => self.power,
        })
    }

    /// Puts a sensor in the main chart, in place of the other one, or takes it out again.
    pub fn set_beside(&mut self, sensor: Sensor, on: bool) {
        if on {
            self.beside = Some(sensor);
            match sensor {
                Sensor::Temperature => self.temperature = true,
                Sensor::Power => self.power = true,
            }
        } else if self.beside == Some(sensor) {
            self.beside = None;
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CpuTab {
    Overview,
    Hardware,
}

/// What the memory page shows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryConfig {
    pub tab: MemoryTab,
    pub chart: ChartConfig,
    /// What the chart shows.
    pub metrics: Selection<MemoryMetric>,
    /// Shows a chart of the power it uses, on the few machines that measure it.
    pub power: bool,
    pub power_style: ChartStyle,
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
    /// Detailed hardware information by slot.
    Hardware,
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
    pub tab: GpuTab,
    /// Which graphics card, counting from zero.
    pub selected: usize,
    pub chart: ChartConfig,
    /// What the chart shows.
    pub metrics: Selection<GpuMetric>,
    /// Shows a chart of its temperature, if it has a sensor.
    pub temperature: bool,
    pub temperature_style: ChartStyle,
    /// What is in the main chart too, with the axis at the right, rather than in a chart of its own.
    /// That axis has one unit, so there is only one. Read it with [`Self::beside`].
    pub beside: Option<Sensor>,
    /// Shows a chart of the power it uses, if it has a sensor.
    pub power: bool,
    pub power_style: ChartStyle,
    /// Shows a bar for each part of the card, such as 3D and video.
    pub engines: bool,
    /// Shows its connection and what it is.
    pub details: bool,
}

impl GpuConfig {
    /// What the main chart has beside its lines, if it is shown at all.
    pub fn beside(&self) -> Option<Sensor> {
        self.beside.filter(|sensor| match sensor {
            Sensor::Temperature => self.temperature,
            Sensor::Power => self.power,
        })
    }

    /// Puts a sensor in the main chart, in place of the other one, or takes it out again.
    pub fn set_beside(&mut self, sensor: Sensor, on: bool) {
        if on {
            self.beside = Some(sensor);
            match sensor {
                Sensor::Temperature => self.temperature = true,
                Sensor::Power => self.power = true,
            }
        } else if self.beside == Some(sensor) {
            self.beside = None;
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum GpuTab {
    Overview,
    Hardware,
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
    pub temperature_style: ChartStyle,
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
    pub history_style: ChartStyle,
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

/// Which view of an external source is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SourcesTab {
    Dashboard,
    Raw,
}

/// What the page about external Prometheus sources shows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourcesConfig {
    /// Which tab is active on the Sources page.
    pub tab: SourcesTab,
    /// Which source is focused, by its file ID (`<id>.toml`). `None` picks the first source.
    pub selected: Option<String>,
    pub chart: ChartConfig,
    /// How what is only up or down is drawn.
    pub status_style: ChartStyle,
    /// Shows inline sparklines in the list of all metrics.
    pub sparklines: bool,
}

/// What the page about things that could not be loaded shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct FailuresConfig {
    /// Shows where each thing was looked for.
    pub sources: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChartConfig {
    /// The main one. The rest is also for those of the temperature and
    /// the power.
    pub shown: bool,
    /// Shows lines at round values and moments, with labels.
    pub grid: bool,
    /// Marks each real sample with a dot.
    pub dots: bool,
    /// How the main one is drawn.
    pub style: ChartStyle,
}

impl Default for ChartConfig {
    fn default() -> Self {
        Self {
            shown: true,
            grid: true,
            dots: true,
            style: ChartStyle::Automatic,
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
            chart_span: ChartSpan::Minute,
            show_fps: false,
            expanded_sidebar: true,
            servers: ServersConfig::default(),
            history: HistoryConfig {
                record: true,
                time_bar: true,
                span: TimeSpan::TenMinutes,
                activity: true,
            },
            layout: Layout::default(),
            board: Board::default(),
            system: SystemConfig {
                tab: SystemTab::Overview,
                overview: true,
                usage: true,
                hardware: true,
                storage: true,
                network: true,
                virtual_adapters: false,
            },
            cpu: CpuConfig {
                tab: CpuTab::Overview,
                chart: ChartConfig::default(),
                mode: CpuChartMode::Overall,
                core_style: ChartStyle::Automatic,
                temperature: true,
                temperature_style: ChartStyle::Automatic,
                beside: None,
                power: true,
                power_style: ChartStyle::Automatic,
                core_bars: true,
                sleep: true,
            },
            memory: MemoryConfig {
                tab: MemoryTab::Overview,
                chart: ChartConfig::default(),
                metrics: Selection::only(MemoryMetric::Ram),
                power: true,
                power_style: ChartStyle::Automatic,
                advanced: false,
                apps: MemoryAppsConfig {
                    small: false,
                    background: false,
                    unfolded: BTreeSet::new(),
                    order: Order::by(MemoryAppColumn::Memory),
                },
            },
            gpu: GpuConfig {
                tab: GpuTab::Overview,
                selected: 0,
                chart: ChartConfig::default(),
                metrics: Selection::only(GpuMetric::Usage),
                temperature: true,
                temperature_style: ChartStyle::Automatic,
                beside: None,
                power: true,
                power_style: ChartStyle::Automatic,
                engines: true,
                details: true,
            },
            disks: DisksConfig {
                selected: None,
                chart: ChartConfig::default(),
                metrics: Selection::only(DiskMetric::Busy),
                temperature: true,
                temperature_style: ChartStyle::Automatic,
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
                history_style: ChartStyle::Bars,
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
            sources: SourcesConfig {
                tab: SourcesTab::Dashboard,
                selected: None,
                chart: ChartConfig::default(),
                status_style: ChartStyle::Automatic,
                sparklines: true,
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

    /// Removes a server and what the board shows of it.
    pub fn remove_server(&mut self, id: &str) {
        if id != LOCAL_SERVER_ID {
            self.servers.remove(id);
            // Another server may get the same ID.
            self.board.forget_machine(id);
        }
    }

    fn apply(self, cx: &mut App) {
        monitor_design::set_appearance(self.appearance, cx);
        monitor_design::set_smooth_slides(self.smooth_slides, cx);
        cx.set_global(self);
    }
}
