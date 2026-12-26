use std::{cmp::Ordering, collections::HashMap, ops::Range, rc::Rc, sync::Arc};

use gpui::{
    AnyElement, App, Context, Div, Entity, Hsla, IntoElement, MouseButton, Pixels, Render,
    SharedString, Size, UniformListScrollHandle, Window, div, prelude::*, px, transparent_black,
    uniform_list,
};
use monitor_core::{AppInfo, AppListSnapshot, NetworkRates, ProcessInfo, ProcessListSnapshot};
use monitor_design::{
    Avatar, Connected, EmblemState, IconButton, SEAM, SortButton, TabularNumbers, Theme,
    TypeScaleExt, type_scale,
};

use super::{
    app_menu::AppMenu,
    control_menu::{menu_area, opens_menu, with_menu},
    page::{Heading, ROW_OVERHANG, adaptive, compare_names, list_area, list_row, toggle, toggles},
};
use crate::{
    config::{AppColumn, AppConfig, AppsConfig, Order},
    format,
    hub::{Hub, TopicSubscription},
    layout::Page,
};

/// All alike, as the list needs.
const ROW_HEIGHT: Pixels = px(40.);

/// The apps that are open and what each uses, with all of its processes together. An arrow lists
/// them one by one.
pub struct AppsPage {
    apps: TopicSubscription<AppListSnapshot>,
    /// Only while the processes of an app are listed, so that they are not measured for nothing.
    processes: Option<TopicSubscription<ProcessListSnapshot>>,
    scroll: UniformListScrollHandle,
    menu: Entity<AppMenu>,
}

impl AppsPage {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            apps: cx.global::<Hub>().clone().subscribe(cx),
            processes: None,
            scroll: UniformListScrollHandle::new(),
            menu: cx.new(AppMenu::new),
        }
    }

    fn content(&mut self, size: Size<Pixels>, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let config = cx.global::<AppConfig>().apps.clone();
        let columns = Columns::new(&config, size.width);
        let list = self.apps.latest(cx);
        let processes = self.processes(list.as_deref(), &config, cx);
        let summary = match &list {
            Some(list) => format!("{} open", list.apps.len()).into(),
            None => SharedString::from("No data"),
        };
        let note = (columns.network == Some(true))
            .then_some("Network is TCP only: Linux does not count UDP, such as QUIC, for each app");
        let toggles = toggles(
            [
                columns
                    .gpu
                    .map(|on| toggle("GPU", on, |app, on| app.apps.gpu = on)),
                columns
                    .network
                    .map(|on| toggle("Network", on, |app, on| app.apps.network = on)),
                Some(toggle("Controls", config.controls, |app, on| {
                    app.apps.controls = on;
                })),
            ]
            .into_iter()
            .flatten(),
        );
        let details = [Some(summary), note.map(SharedString::from)];

        div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                Heading {
                    page: Page::Apps,
                    state: EmblemState::of_known(list.is_some()),
                    details: details.into_iter().flatten().collect(),
                    value: None,
                }
                .element(size.width, cx),
            )
            .child(toggles)
            .child(header(columns, config.order))
            .children(list.map(|list| self.list(list, processes, columns, &config)))
            .child(self.menu.clone())
    }

    /// `None` if there is no data, or no app to list the processes of.
    fn processes(
        &mut self,
        list: Option<&AppListSnapshot>,
        config: &AppsConfig,
        cx: &mut Context<Self>,
    ) -> Option<Arc<ProcessListSnapshot>> {
        let is_unfolded = |app: &AppInfo| config.unfolded.contains(&*app.id);
        if !list.is_some_and(|list| list.apps.iter().any(is_unfolded)) {
            self.processes = None;
            return None;
        }
        self.processes
            .get_or_insert_with(|| cx.global::<Hub>().clone().subscribe(cx))
            .latest(cx)
    }

    /// Only the visible rows are built. A click on an app opens the menu, if that is turned on.
    fn list(
        &self,
        list: Arc<AppListSnapshot>,
        processes: Option<Arc<ProcessListSnapshot>>,
        columns: Columns,
        config: &AppsConfig,
    ) -> Div {
        let rows: Rc<[Row]> = arrange(&list.apps, processes, config).into();
        let menu = config.controls.then(|| self.menu.clone());
        let area = list_area();
        let area = match menu.clone() {
            Some(menu) => menu_area(area, menu),
            None => area,
        };
        area.child(
            uniform_list(
                "apps",
                rows.len(),
                move |range: Range<usize>, _: &mut Window, cx: &mut App| {
                    let row = |place: usize| {
                        let (index, is_unfolded) = match &rows[place] {
                            Row::App { index, is_unfolded } => (*index, *is_unfolded),
                            Row::Process { process, is_last } => {
                                let row = process_row(process, columns);
                                let part = if *is_last { Part::Last } else { Part::Middle };
                                return part.space(part.tile(row, cx)).into_any_element();
                            }
                            Row::NoProcesses => {
                                let row = Part::Last.tile(no_processes(columns), cx);
                                return Part::Last.space(row).into_any_element();
                            }
                        };
                        let app = &list.apps[index];
                        // Those of the past cannot be acted on.
                        let menu = menu.as_ref().filter(|_| app.live.is_some());
                        let row = app_row(app, is_unfolded, columns);
                        if is_unfolded {
                            let row = Part::First.tile(row, cx);
                            let row = match menu {
                                Some(menu) => opens_menu(row, app, menu)
                                    .hover(|row| row.bg(Part::pointed(cx)))
                                    .into_any_element(),
                                None => row.into_any_element(),
                            };
                            return Part::First.space(row).into_any_element();
                        }
                        let is_below_tiles =
                            place > 0 && !matches!(rows[place - 1], Row::App { .. });
                        // The line would touch the round corners.
                        let row = list_row(row, cx)
                            .when(is_below_tiles, |row| row.border_color(transparent_black()));
                        match menu {
                            Some(menu) => with_menu(row, app, menu, cx).into_any_element(),
                            None => row.into_any_element(),
                        }
                    };
                    range.map(row).collect()
                },
            )
            .track_scroll(&self.scroll)
            .size_full(),
        )
    }
}

impl Render for AppsPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        adaptive(cx, Self::content)
    }
}

/// One line of the list.
#[derive(Debug, Clone, PartialEq)]
enum Row {
    App {
        /// In the snapshot.
        index: usize,
        is_unfolded: bool,
    },
    /// One of the app above it.
    Process { process: ProcessInfo, is_last: bool },
    /// The processes of the app above it are not known.
    NoProcesses,
}

/// Every app, and under each unfolded one its processes, in the same order.
fn arrange(
    apps: &[AppInfo],
    processes: Option<Arc<ProcessListSnapshot>>,
    config: &AppsConfig,
) -> Vec<Row> {
    let processes = processes.iter().flat_map(|list| &list.processes);
    // Those of each app are looked up by where they are in the snapshot: busiest first.
    let by_pid: HashMap<u32, (usize, &ProcessInfo)> = processes
        .enumerate()
        .map(|(place, process)| (process.pid, (place, process)))
        .collect();
    let mut rows = Vec::with_capacity(apps.len());
    for index in ordered(apps, config.order) {
        let app = &apps[index];
        let is_unfolded = config.unfolded.contains(&*app.id);
        rows.push(Row::App { index, is_unfolded });
        if !is_unfolded {
            continue;
        }
        // The two snapshots are not of the same instant, so one that has just started or ended may
        // be missing.
        let pids = app.pids.iter().flatten();
        let mut found: Vec<_> = pids.filter_map(|pid| by_pid.get(pid)).collect();
        found.sort_by(|(a_place, a), (b_place, b)| {
            compare_processes(a, b, config.order).then(a_place.cmp(b_place))
        });
        if found.is_empty() {
            rows.push(Row::NoProcesses);
        }
        let count = found.len();
        rows.extend(
            found
                .into_iter()
                .enumerate()
                .map(|(place, (_, process))| Row::Process {
                    process: (*process).clone(),
                    is_last: place + 1 == count,
                }),
        );
    }
    rows
}

/// An unfolded app and its processes are tiles that make up one piece: the app in the main color, and
/// its processes in another.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Part {
    First,
    Middle,
    Last,
}

impl Part {
    /// Around the whole piece, above and below.
    const MARGIN: Pixels = px(4.);

    fn tile(self, row: Div, cx: &App) -> Div {
        let scheme = Theme::of(cx);
        let (color, text) = match self {
            // Not its container, which some avatars have too: they would vanish.
            Self::First => (scheme.primary, scheme.on_primary),
            Self::Middle | Self::Last => {
                (scheme.secondary_container, scheme.on_secondary_container)
            }
        };
        // How many there are only matters for the corners.
        let index = self as usize;
        row.h_full()
            .px(ROW_OVERHANG)
            .bg(color)
            .text_color(text)
            .connected(index, Self::Last as usize + 1, 1)
    }

    /// The color of the first tile under the pointer: only the app can be clicked.
    fn pointed(cx: &App) -> Hsla {
        let scheme = Theme::of(cx);
        scheme.primary.blend(scheme.on_primary.opacity(0.08))
    }

    /// Puts the tile in a row as tall as the others.
    fn space(self, tile: impl IntoElement) -> Div {
        div()
            .w_full()
            .h(ROW_HEIGHT)
            .pt(if self == Self::First {
                Self::MARGIN
            } else {
                SEAM
            })
            .when(self == Self::Last, |space| space.pb(Self::MARGIN))
            .child(tile)
    }
}

fn compare_processes(a: &ProcessInfo, b: &ProcessInfo, order: Order<AppColumn>) -> Ordering {
    match order.by {
        AppColumn::Name => order
            .directed(compare_names(&a.name, &b.name))
            .then(a.pid.cmp(&b.pid)),
        AppColumn::Cpu => order.measured(a.cpu, b.cpu, f32::total_cmp),
        AppColumn::Memory => order.directed(a.rss_bytes.cmp(&b.rss_bytes)),
        // Measured only for the whole app.
        AppColumn::Gpu | AppColumn::Received | AppColumn::Sent => Ordering::Equal,
    }
}

/// Indices in `apps`.
fn ordered(apps: &[AppInfo], order: Order<AppColumn>) -> Vec<usize> {
    let mut rows: Vec<usize> = (0..apps.len()).collect();
    // Stable, so equal ones stay in the order of the snapshot: busiest first.
    rows.sort_by(|&a, &b| compare(&apps[a], &apps[b], order));
    rows
}

fn compare(a: &AppInfo, b: &AppInfo, order: Order<AppColumn>) -> Ordering {
    let network = |rate: fn(NetworkRates) -> u64| {
        order.measured(a.network.map(rate), b.network.map(rate), u64::cmp)
    };
    match order.by {
        AppColumn::Name => order
            .directed(compare_names(&a.name, &b.name))
            .then_with(|| a.id.cmp(&b.id)),
        AppColumn::Cpu => order.measured(a.cpu, b.cpu, f32::total_cmp),
        AppColumn::Memory => order.measured(a.memory, b.memory, u64::cmp),
        AppColumn::Gpu => order.measured(a.gpu, b.gpu, f32::total_cmp),
        AppColumn::Received => network(|network| network.received),
        AppColumn::Sent => network(|network| network.sent),
    }
}

/// Whether to show each optional column, or `None` if there is no room for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Columns {
    gpu: Option<bool>,
    network: Option<bool>,
    /// Whether each app has one, which is up to the room alone.
    avatar: bool,
}

impl Columns {
    const GAP: Pixels = px(12.);
    const MIN_NAME: Pixels = px(96.);
    const CPU: Pixels = px(64.);
    const MEMORY: Pixels = px(84.);
    const GPU: Pixels = px(64.);
    const RATE: Pixels = px(100.);
    const AVATAR: Pixels = px(26.);
    /// The arrow to list the processes of an app.
    const FOLD: Pixels = px(24.);
    const FOLD_GAP: Pixels = px(4.);

    fn new(config: &AppsConfig, width: Pixels) -> Self {
        let fold = Self::FOLD + Self::FOLD_GAP;
        let mut room = width - fold - Self::MIN_NAME - Self::CPU - Self::MEMORY - Self::GAP * 2.;
        let mut fit = |needed: Pixels, shown: bool| {
            let fits = room >= needed;
            if fits && shown {
                room -= needed;
            }
            fits.then_some(shown)
        };
        let gpu = fit(Self::GPU + Self::GAP, config.gpu);
        let network = fit((Self::RATE + Self::GAP) * 2., config.network);
        let avatar = fit(Self::AVATAR + Self::GAP, true).is_some();
        Self {
            gpu,
            network,
            avatar,
        }
    }

    /// How far the name of an app is from the left, and so also those of its processes.
    fn indent(self) -> Pixels {
        let avatar = Self::AVATAR + Self::GAP;
        Self::FOLD + Self::FOLD_GAP + if self.avatar { avatar } else { px(0.) }
    }

    /// Lays out the header, every app and every process alike.
    fn row(self, [name, cpu, memory, gpu, received, sent]: [AnyElement; 6]) -> Div {
        let number =
            |width: Pixels, cell: AnyElement| div().flex_none().w(width).text_right().child(cell);
        div()
            .w_full()
            .flex()
            .items_center()
            .gap(Self::GAP)
            .child(div().flex_1().min_w_0().child(name))
            .child(number(Self::CPU, cpu))
            .child(number(Self::MEMORY, memory))
            .when(self.gpu == Some(true), |row| {
                row.child(number(Self::GPU, gpu))
            })
            .when(self.network == Some(true), |row| {
                row.child(number(Self::RATE, received))
                    .child(number(Self::RATE, sent))
            })
    }
}

/// The name of each column, which orders the list by it.
fn header(columns: Columns, order: Order<AppColumn>) -> Div {
    let title = |label: &'static str, column: AppColumn| {
        let button = SortButton::new(label, label)
            .descending(order.descending_by(column))
            .on_click(move |_, _, cx| {
                AppConfig::update(cx, |app| app.apps.order.choose(column));
            });
        if column == AppColumn::Name {
            button.into_any_element()
        } else {
            button.align_end().into_any_element()
        }
    };
    columns
        .row([
            title("Name", AppColumn::Name),
            title("CPU", AppColumn::Cpu),
            title("Memory", AppColumn::Memory),
            title("GPU", AppColumn::Gpu),
            title("Received", AppColumn::Received),
            title("Sent", AppColumn::Sent),
        ])
        .flex_none()
        .type_style(type_scale::LABEL_MEDIUM)
}

fn app_row(app: &AppInfo, is_unfolded: bool, columns: Columns) -> Div {
    let rate = |rate: fn(NetworkRates) -> u64| {
        let rate = app.network.map(rate);
        format::or_dash(rate.map(format::bytes_per_second)).into_any_element()
    };
    let name = SharedString::from(&*app.name);
    let id = app.id.clone();
    columns
        .row([
            div()
                .flex()
                .items_center()
                .child(fold_button(&app.id, is_unfolded).mr(Columns::FOLD_GAP))
                // The same as in the menu.
                .when(columns.avatar, |cell| {
                    let avatar = Avatar::new(name.clone()).size(Columns::AVATAR);
                    cell.child(div().flex_none().mr(Columns::GAP).child(avatar))
                })
                .child(div().flex_1().min_w_0().truncate().child(name))
                .into_any_element(),
            format::percent(app.cpu, 1).into_any_element(),
            format::or_dash(app.memory.map(format::bytes)).into_any_element(),
            format::percent(app.gpu, 1).into_any_element(),
            rate(|network| network.received),
            rate(|network| network.sent),
        ])
        .debug_selector(|| format!("app-{id}"))
        .h(ROW_HEIGHT)
        .type_style(type_scale::BODY_MEDIUM)
        .tabular_numbers()
}

/// The arrow that lists the processes of an app, or hides them.
fn fold_button(id: &Arc<str>, is_unfolded: bool) -> Div {
    let (icon, tooltip) = if is_unfolded {
        ("chevron-down", "Hide its processes")
    } else {
        ("chevron-right", "Show its processes")
    };
    let (app, selector) = (id.clone(), id.clone());
    div()
        .debug_selector(|| format!("fold-{selector}"))
        .flex_none()
        // Otherwise, it would also click the row.
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(
            IconButton::new(SharedString::from(format!("fold-{id}")), icon)
                .size(Columns::FOLD)
                .tooltip(tooltip)
                // In the colors of the tile it is on.
                .when(is_unfolded, IconButton::filled)
                .on_click(move |_, _, cx| AppConfig::update(cx, |config| config.apps.fold(&app))),
        )
}

/// Its memory includes what it shares with others, so those of an app add up to more than the app
/// uses.
fn process_row(process: &ProcessInfo, columns: Columns) -> Div {
    let pid = process.pid;
    let not_measured = || format::or_dash(None).into_any_element();
    let name = div()
        .flex()
        .items_center()
        .gap_2()
        .pl(columns.indent())
        .child(
            div()
                .min_w_0()
                .truncate()
                .child(SharedString::from(&*process.name)),
        )
        // Where there is no room for avatars, it would leave too little for the name.
        .when(columns.avatar, |cell| {
            cell.child(
                div()
                    .flex_none()
                    .type_style(type_scale::BODY_SMALL)
                    .child(pid.to_string()),
            )
        });
    columns
        .row([
            name.into_any_element(),
            format::percent(process.cpu, 1).into_any_element(),
            format::bytes(process.rss_bytes).into_any_element(),
            not_measured(),
            not_measured(),
            not_measured(),
        ])
        .debug_selector(|| format!("app-process-{pid}"))
        .type_style(type_scale::BODY_MEDIUM)
        .tabular_numbers()
}

fn no_processes(columns: Columns) -> Div {
    div()
        .debug_selector(|| "app-no-processes".into())
        .w_full()
        .flex()
        .items_center()
        .child(div().pl(columns.indent()).child("No data"))
        .type_style(type_scale::BODY_MEDIUM)
}

#[cfg(test)]
mod tests {
    use gpui::{
        Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, TestAppContext, VisualTestContext,
    };
    use monitor_core::{ProcessState, Timestamp};

    use super::*;
    use crate::{
        time_machine::TimeMachine,
        views::{
            RootView,
            testing::{click, fake_app, fake_apps},
        },
    };

    #[test]
    fn optional_columns_need_room() {
        let both = AppConfig::default().apps;
        let columns = |config, width: f32| {
            let Columns { gpu, network, .. } = Columns::new(config, px(width));
            (gpu, network)
        };
        assert_eq!(columns(&both, 800.), (Some(true), Some(true)));
        assert_eq!(columns(&both, 400.), (Some(true), None));
        assert_eq!(columns(&both, 270.), (None, None));
        // Hiding one makes room for the other.
        let no_gpu = AppsConfig {
            gpu: false,
            ..both.clone()
        };
        assert_eq!(columns(&no_gpu, 540.), (Some(false), Some(true)));
        assert_eq!(columns(&both, 540.), (Some(true), None));
    }

    /// The PIDs under the unfolded app "Busy", or `None` if they are not known.
    fn listed(
        order: Order<AppColumn>,
        pids: Option<Vec<u32>>,
        processes: Option<Vec<ProcessInfo>>,
    ) -> Option<Vec<u32>> {
        let mut apps = fake_apps().apps;
        apps[0].pids = pids;
        let mut config = AppConfig::default().apps;
        config.order = order;
        config.fold("org.example.Busy");
        config.fold("org.example.NotOpen");
        let processes = processes.map(|processes| ProcessListSnapshot { processes }.into());
        let rows = arrange(&apps, processes, &config);
        let is_busy = |row: &Row| matches!(row, Row::App { index: 0, .. });
        let place = rows.iter().position(is_busy).unwrap();
        let under: Vec<_> = rows[place + 1..]
            .iter()
            .take_while(|row| !matches!(row, Row::App { .. }))
            .collect();
        // Nothing is under the others.
        assert_eq!(rows.len(), apps.len() + under.len());
        if under == [&Row::NoProcesses] {
            return None;
        }
        let pid = |row: &&Row| match row {
            Row::Process { process, .. } => process.pid,
            other => panic!("{other:?}"),
        };
        // Only the last one closes the piece.
        let is_last = |row: &&Row| matches!(row, Row::Process { is_last: true, .. });
        let last: Vec<usize> = (0..under.len()).filter(|&i| is_last(&under[i])).collect();
        assert_eq!(last, [under.len() - 1]);
        Some(under.iter().map(pid).collect())
    }

    #[test]
    fn processes_follow_the_order_of_the_apps() {
        use AppColumn::*;
        let process = |pid, name: &str, cpu, rss_bytes| ProcessInfo {
            pid,
            name: name.into(),
            parent: None,
            cpu,
            rss_bytes,
            own_bytes: None,
            state: ProcessState::Sleeping,
            live: None,
        };
        let processes = vec![
            process(7, "Web", Some(9.), 10),
            process(99, "other", Some(8.), 50),
            process(5, "main", Some(1.), 30),
            process(6, "gpu", None, 20),
        ];
        // The last one ended before the processes were listed.
        let pids = Some(vec![5, 6, 7, 1000]);
        let list = |by, descending| {
            let order = Order { by, descending };
            listed(order, pids.clone(), Some(processes.clone())).unwrap()
        };
        assert_eq!(list(Name, false), [6, 5, 7]);
        assert_eq!(list(Name, true), [7, 5, 6]);
        // The one that was not measured is always last.
        assert_eq!(list(Cpu, false), [5, 7, 6]);
        assert_eq!(list(Cpu, true), [7, 5, 6]);
        assert_eq!(list(Memory, false), [7, 6, 5]);
        assert_eq!(list(Memory, true), [5, 6, 7]);
        for by in [Gpu, Received, Sent] {
            assert_eq!(list(by, false), [7, 5, 6]);
            assert_eq!(list(by, true), [7, 5, 6]);
        }

        // Neither what an old recording lacks, nor a moment without one of the snapshots.
        let order = Order::by(Cpu);
        assert_eq!(listed(order, None, Some(processes)), None);
        assert_eq!(listed(order, pids, None), None);
    }

    #[test]
    fn every_column_orders_both_ways() {
        use AppColumn::*;
        let apps = fake_apps().apps;
        for (by, ascending, descending) in [
            (
                Name,
                ["asleep", "Busy", "Unknown"],
                ["Unknown", "Busy", "asleep"],
            ),
            // The one that was not measured is always last.
            (
                Cpu,
                ["asleep", "Busy", "Unknown"],
                ["Busy", "asleep", "Unknown"],
            ),
            (
                Memory,
                ["Busy", "asleep", "Unknown"],
                ["asleep", "Busy", "Unknown"],
            ),
            (
                Gpu,
                ["Busy", "asleep", "Unknown"],
                ["asleep", "Busy", "Unknown"],
            ),
            (
                Received,
                ["asleep", "Busy", "Unknown"],
                ["Busy", "asleep", "Unknown"],
            ),
            (
                Sent,
                ["asleep", "Busy", "Unknown"],
                ["Busy", "asleep", "Unknown"],
            ),
        ] {
            for (descending, expected) in [(false, ascending), (true, descending)] {
                let order = Order { by, descending };
                let rows = ordered(&apps, order);
                let names: Vec<&str> = rows.iter().map(|&index| &*apps[index].name).collect();
                assert_eq!(names, expected, "{order:?}");
            }
        }
    }

    const BUSY: &str = "app-org.example.Busy";
    const PAUSED: &str = "app-org.example.Paused";

    /// The page alone, with its snapshot.
    fn open(cx: &mut TestAppContext) -> (&mut VisualTestContext, impl Sized) {
        let (hub, engine, wakes) = cx.update(fake_app);
        cx.update(|cx| {
            AppConfig::update(cx, |app| {
                app.layout.show_alone(Page::Apps);
                app.appearance.reduced_motion = true;
            });
        });
        let (_root, cx) = cx.add_window_view(RootView::new);
        cx.update(|_, cx| hub.deliver_next(&wakes, cx));
        cx.run_until_parked();
        (cx, (engine, wakes))
    }

    #[gpui::test]
    fn a_click_offers_to_act_on_a_live_app(cx: &mut TestAppContext) {
        let (cx, _app) = open(cx);
        let shows = |selector: &'static str, cx: &mut VisualTestContext| {
            cx.debug_bounds(selector).is_some()
        };
        click(BUSY, cx);
        assert!(shows("app-menu-Pause", cx) && !shows("app-menu-Resume", cx));
        cx.simulate_keystrokes("escape");
        assert!(!shows("app-menu-End", cx));
        click(PAUSED, cx);
        assert!(shows("app-menu-Resume", cx) && !shows("app-menu-Pause", cx));
        // A click outside only closes it.
        click("sort-Name", cx);
        assert!(!shows("app-menu-End", cx));

        // It takes a second click to end all of it.
        click(BUSY, cx);
        let item = cx.debug_bounds("app-menu-End").unwrap().center();
        // Leaving it would take back the first click.
        cx.simulate_mouse_move(item, None, Modifiers::default());
        click("app-menu-End", cx);
        assert!(shows("app-menu-End", cx));
        click("app-menu-End", cx);
        assert!(!shows("app-menu-End", cx));

        // Going to the past closes it, and nothing was recorded then.
        click(BUSY, cx);
        assert!(shows("app-menu-End", cx));
        cx.update(|_, cx| {
            let machine = TimeMachine::global(cx);
            machine.update(cx, |machine, cx| machine.go_to(Timestamp::now(), cx));
        });
        cx.run_until_parked();
        assert!(!shows("app-menu-End", cx));
        cx.update(|_, cx| {
            TimeMachine::global(cx).update(cx, |machine, cx| machine.go_live(cx));
        });
    }

    #[gpui::test]
    fn the_arrow_lists_the_processes_of_an_app(cx: &mut TestAppContext) {
        const FOLD: &str = "fold-org.example.Busy";
        let (hub, _engine, wakes) = cx.update(fake_app);
        cx.update(|cx| {
            AppConfig::update(cx, |app| {
                app.layout.show_alone(Page::Apps);
                app.appearance.reduced_motion = true;
            });
        });
        let (_root, cx) = cx.add_window_view(RootView::new);
        cx.update(|_, cx| hub.deliver_next(&wakes, cx));
        cx.run_until_parked();
        let shows = |selector: &'static str, cx: &mut VisualTestContext| {
            cx.debug_bounds(selector).is_some()
        };
        assert!(!shows("app-process-1", cx));
        assert_eq!(hub.subscriber_count::<ProcessListSnapshot>(), 0);

        click(FOLD, cx);
        // It is not a click on the app.
        assert!(!shows("app-menu-End", cx));
        assert!(shows("app-no-processes", cx), "nothing is measured yet");
        assert_eq!(hub.subscriber_count::<ProcessListSnapshot>(), 1);
        cx.update(|_, cx| hub.deliver_next(&wakes, cx));
        cx.run_until_parked();
        assert!(!shows("app-no-processes", cx));
        let app = cx.debug_bounds(BUSY).unwrap();
        for pid in ["app-process-1", "app-process-2"] {
            let process = cx.debug_bounds(pid).unwrap();
            assert!(process.top() >= app.bottom());
        }
        assert!(!shows("app-process-3", cx));

        // One that does not say which ones it has.
        click("fold-unknown", cx);
        assert!(shows("app-no-processes", cx));
        click("fold-unknown", cx);

        click(FOLD, cx);
        assert!(!shows("app-process-1", cx));
        assert_eq!(hub.subscriber_count::<ProcessListSnapshot>(), 0);
    }

    #[gpui::test]
    fn leaving_an_action_takes_back_the_first_click(cx: &mut TestAppContext) {
        const END: &str = "app-menu-End";
        let (cx, _app) = open(cx);
        click(BUSY, cx);
        let end = cx.debug_bounds(END).unwrap().center();
        let pause = cx.debug_bounds("app-menu-Pause").unwrap().center();
        let point_at = |position, cx: &mut VisualTestContext| {
            cx.simulate_mouse_move(position, None, Modifiers::default());
        };
        point_at(end, cx);
        click(END, cx);
        point_at(pause, cx);
        point_at(end, cx);
        click(END, cx);
        assert!(cx.debug_bounds(END).is_some());
        click(END, cx);
        assert!(cx.debug_bounds(END).is_none());
    }

    #[gpui::test]
    fn a_double_click_on_the_list_does_not_reach_the_menu(cx: &mut TestAppContext) {
        let (cx, _app) = open(cx);
        click(PAUSED, cx);
        // Runs on the first click, but not on the second one of a double click.
        let position = cx.debug_bounds("app-menu-Resume").unwrap().center();
        let modifiers = Modifiers::default();
        cx.simulate_mouse_move(position, None, modifiers);
        cx.simulate_event(MouseDownEvent {
            position,
            modifiers,
            button: MouseButton::Left,
            click_count: 2,
            first_mouse: false,
        });
        cx.simulate_event(MouseUpEvent {
            position,
            modifiers,
            button: MouseButton::Left,
            click_count: 2,
        });
        assert!(cx.debug_bounds("app-menu-Resume").is_some());
        click("app-menu-Resume", cx);
        assert!(cx.debug_bounds("app-menu-Resume").is_none());
    }

    #[gpui::test]
    fn nothing_can_be_run_while_the_menu_leaves(cx: &mut TestAppContext) {
        let (cx, _app) = open(cx);
        cx.update(|_, cx| AppConfig::update(cx, |app| app.appearance.reduced_motion = false));
        cx.run_until_parked();
        click(BUSY, cx);
        assert!(cx.debug_bounds("app-menu-End").is_some());
        cx.simulate_keystrokes("escape");
        assert!(cx.debug_bounds("app-menu-End").is_none());
    }

    #[gpui::test]
    fn without_controls_a_click_does_nothing(cx: &mut TestAppContext) {
        let (cx, _app) = open(cx);
        click("toggle-Controls", cx);
        click(BUSY, cx);
        assert!(cx.debug_bounds("app-menu-End").is_none());
    }
}
