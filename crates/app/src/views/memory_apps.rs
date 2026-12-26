//! Which apps and processes use the RAM.

use std::{
    cmp::Ordering,
    collections::{HashMap, HashSet},
    ops::Range,
    rc::Rc,
    sync::Arc,
};

use gpui::{
    App, Context, Div, Hsla, IntoElement, Pixels, Render, SharedString, Size,
    UniformListScrollHandle, Window, div, prelude::*, px, transparent_black, uniform_list,
};
use monitor_core::{AppInfo, AppListSnapshot, MemorySnapshot, ProcessInfo, ProcessListSnapshot};
use monitor_design::{
    Avatar, Icon, IconButton, MEMORY_ICON, MetricBar, SortButton, Theme, TypeScaleExt, type_scale,
};

use super::{
    memory::composition,
    page::{adaptive, compare_names, list_area, list_row},
};
use crate::{
    config::{AppConfig, MemoryAppColumn, MemoryAppsConfig, Order},
    format,
    hub::{Hub, TopicSubscription},
};

/// All alike, as the list needs.
const ROW_HEIGHT: Pixels = px(48.);

/// With more apps than this, those that use little are hidden behind a single row.
const MANY_APPS: usize = 5;

/// An app that uses less than this part of the RAM in use uses little.
const LITTLE: f32 = 0.05;

/// Splits the RAM in use between the open apps, what runs in the background, and the system. Each
/// has a bar with its share of it. An arrow lists the processes of an app one by one.
///
/// It exists only while it is shown, so that nothing is measured for it otherwise.
pub struct MemoryApps {
    memory: TopicSubscription<MemorySnapshot>,
    apps: TopicSubscription<AppListSnapshot>,
    processes: TopicSubscription<ProcessListSnapshot>,
    listing: Option<Listing>,
    scroll: UniformListScrollHandle,
}

impl MemoryApps {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let hub = cx.global::<Hub>().clone();
        Self {
            memory: hub.subscribe(cx),
            apps: hub.subscribe(cx),
            processes: hub.subscribe(cx),
            listing: None,
            scroll: UniformListScrollHandle::new(),
        }
    }

    /// `None` if there is no data.
    fn listing(&mut self, cx: &App) -> Option<&Listing> {
        let previous = self.listing.take();
        let sources = Sources {
            memory: self.memory.latest(cx)?,
            apps: self.apps.latest(cx)?,
            processes: self.processes.latest(cx),
        };
        let config = &cx.global::<AppConfig>().memory.apps;
        let listing = match previous {
            Some(old) if old.config == *config && old.sources.are(&sources) => old,
            _ => Listing::new(sources, config.clone()),
        };
        Some(self.listing.insert(listing))
    }

    fn content(&mut self, size: Size<Pixels>, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let scroll = self.scroll.clone();
        let muted = Theme::of(cx).on_surface_variant;
        let page = div()
            .debug_selector(|| "memory-apps".into())
            .size_full()
            .flex()
            .flex_col()
            .gap_4();
        let Some(listing) = self.listing(cx) else {
            return page
                .type_style(type_scale::BODY_MEDIUM)
                .text_color(muted)
                .child("No data");
        };
        let used = listing.sources.memory.used();
        let note = format!("Each bar is a share of the {} in use", format::bytes(used));
        page.child(
            div()
                .flex_none()
                .flex()
                .flex_col()
                .gap_3()
                .child(listing.composition(size.width, cx))
                .child(
                    div()
                        .truncate()
                        .type_style(type_scale::BODY_SMALL)
                        .text_color(muted)
                        .child(note),
                ),
        )
        .child(header(listing.config.order))
        .child(listing.element(&scroll, size.width >= Indent::MIN_WIDTH_WITH_AVATARS))
    }
}

impl Render for MemoryApps {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        adaptive(cx, Self::content)
    }
}

struct Sources {
    memory: Arc<MemorySnapshot>,
    apps: Arc<AppListSnapshot>,
    processes: Option<Arc<ProcessListSnapshot>>,
}

impl Sources {
    fn are(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.memory, &other.memory)
            && Arc::ptr_eq(&self.apps, &other.apps)
            && self.processes.as_ref().map(Arc::as_ptr) == other.processes.as_ref().map(Arc::as_ptr)
    }
}

/// What a set of snapshots says. Kept between renders, because the view redraws on every frame while
/// the bars glide.
struct Listing {
    sources: Sources,
    config: MemoryAppsConfig,
    split: Split,
    rows: Rc<[Row]>,
}

impl Listing {
    fn new(sources: Sources, config: MemoryAppsConfig) -> Self {
        let processes = sources.processes.iter().flat_map(|list| &list.processes);
        let owners = Owners::new(&sources.apps.apps, processes);
        let used = sources.memory.used();
        let split = Split::new(&sources.apps.apps, &owners, used);
        let rows = arrange(&sources.apps.apps, &owners, split, used, &config);
        Self {
            rows: rows.into(),
            split,
            sources,
            config,
        }
    }

    /// The whole RAM. What is not known is left out.
    fn composition(&self, width: Pixels, cx: &App) -> Div {
        let scheme = Theme::of(cx);
        let memory = &self.sources.memory;
        let parts = [
            ("Open apps", self.split.apps, scheme.primary),
            ("Background", self.split.background, scheme.tertiary),
            ("System and other", self.split.other, scheme.outline),
            (
                "Available",
                Some(memory.available),
                scheme.surface_container_highest,
            ),
        ];
        let known = parts
            .into_iter()
            .filter_map(|(label, bytes, color)| Some((label, bytes?, color)));
        composition(known.collect(), memory.total, width, cx)
    }

    /// Only the visible rows are built.
    fn element(&self, scroll: &UniformListScrollHandle, avatars: bool) -> impl IntoElement + use<> {
        let (rows, used) = (self.rows.clone(), self.sources.memory.used());
        list_area().child(
            uniform_list(
                "memory-apps",
                rows.len(),
                move |range: Range<usize>, _: &mut Window, cx: &mut App| {
                    rows[range]
                        .iter()
                        .map(|row| row.element(used, avatars, cx))
                        .collect()
                },
            )
            .track_scroll(scroll)
            .size_full(),
        )
    }
}

/// Which processes belong to each app.
struct Owners<'a> {
    /// Of each app, in order. `None` if it is not known which ones it has.
    apps: Vec<Option<Vec<&'a ProcessInfo>>>,
    /// Those of no app. `None` if some may belong to one, or if there is no list of processes.
    background: Option<Vec<&'a ProcessInfo>>,
}

impl<'a> Owners<'a> {
    fn new(apps: &[AppInfo], processes: impl Iterator<Item = &'a ProcessInfo>) -> Self {
        let by_pid: HashMap<u32, &ProcessInfo> =
            processes.map(|process| (process.pid, process)).collect();
        let owned: Option<HashSet<u32>> = apps
            .iter()
            .map(|app| app.pids.as_ref())
            .collect::<Option<Vec<_>>>()
            .map(|pids| pids.into_iter().flatten().copied().collect());
        let background = owned.filter(|_| !by_pid.is_empty()).map(|owned| {
            by_pid
                .values()
                .filter(|process| !owned.contains(&process.pid))
                // The threads of the kernel, of which there are hundreds, have no memory.
                .filter(|process| process.own_bytes != Some(0))
                .copied()
                .collect()
        });
        // The snapshots are not of the same instant, so one that has just started or ended may be
        // missing.
        let of_app = |app: &AppInfo| {
            let pids = app.pids.iter().flatten();
            let found: Vec<_> = pids.filter_map(|pid| by_pid.get(pid)).copied().collect();
            (!found.is_empty()).then_some(found)
        };
        Self {
            apps: apps.iter().map(of_app).collect(),
            background,
        }
    }
}

/// `None` if it is not known for one of them: the sum would be too low without saying so.
fn own_memory(processes: &[&ProcessInfo]) -> Option<u64> {
    processes.iter().map(|process| process.own_bytes).sum()
}

/// The RAM in use, in bytes. `None` is what is not known.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Split {
    apps: Option<u64>,
    background: Option<u64>,
    /// The rest: the kernel, drivers, and what processes in the background share.
    other: Option<u64>,
}

impl Split {
    fn new(apps: &[AppInfo], owners: &Owners, used: u64) -> Self {
        let apps = apps.iter().map(|app| app.memory).sum::<Option<u64>>();
        let background = owners.background.as_deref().and_then(own_memory);
        let known = apps.zip(background);
        Self {
            apps,
            background,
            other: known.map(|(apps, background)| used.saturating_sub(apps + background)),
        }
    }
}

/// One line of the list.
#[derive(Debug, Clone, PartialEq)]
enum Row {
    App {
        id: Arc<str>,
        name: Arc<str>,
        processes: u32,
        memory: Option<u64>,
        is_unfolded: bool,
    },
    /// One of the app above it, or of those in the background.
    Process {
        pid: u32,
        name: Arc<str>,
        memory: Option<u64>,
        /// Among those under the same row, counting from zero. So are the others with a stripe.
        is_odd: bool,
    },
    /// What the app above it uses beyond what is each process's own.
    Shared {
        app: Arc<str>,
        memory: u64,
        is_odd: bool,
    },
    /// The processes of the app above it are not known.
    NoProcesses,
    /// Stands for the apps that use little. They are under it if it is unfolded.
    Small {
        apps: u32,
        memory: u64,
        is_unfolded: bool,
    },
    Background {
        processes: u32,
        memory: Option<u64>,
        is_unfolded: bool,
    },
    Other {
        memory: u64,
    },
}

/// The apps, and under them what is not an app.
fn arrange(
    apps: &[AppInfo],
    owners: &Owners,
    split: Split,
    used: u64,
    config: &MemoryAppsConfig,
) -> Vec<Row> {
    let mut order: Vec<usize> = (0..apps.len()).collect();
    order.sort_by(|&a, &b| {
        let key = |index: usize| (&*apps[index].name, apps[index].memory);
        compare(key(a), key(b), config.order).then_with(|| apps[a].id.cmp(&apps[b].id))
    });
    let small = small_apps(apps, used);
    let (small, large): (Vec<usize>, Vec<usize>) =
        order.into_iter().partition(|index| small.contains(index));

    let mut rows = Vec::new();
    let list = |rows: &mut Vec<Row>, index: usize| {
        let app = &apps[index];
        let is_unfolded = config.unfolded.contains(&*app.id);
        rows.push(Row::App {
            id: app.id.clone(),
            name: app.name.clone(),
            processes: app.processes,
            memory: app.memory,
            is_unfolded,
        });
        if !is_unfolded {
            return;
        }
        let Some(processes) = &owners.apps[index] else {
            rows.push(Row::NoProcesses);
            return;
        };
        rows.extend(process_rows(processes, config.order));
        let own = own_memory(processes);
        if let Some((all, own)) = app.memory.zip(own).filter(|(all, own)| all > own) {
            rows.push(Row::Shared {
                app: app.id.clone(),
                memory: all - own,
                is_odd: processes.len() % 2 == 1,
            });
        }
    };
    for index in large {
        list(&mut rows, index);
    }
    if !small.is_empty() {
        rows.push(Row::Small {
            apps: small.len() as u32,
            memory: small.iter().filter_map(|&index| apps[index].memory).sum(),
            is_unfolded: config.small,
        });
        if config.small {
            for index in small {
                list(&mut rows, index);
            }
        }
    }
    if let Some(processes) = &owners.background {
        rows.push(Row::Background {
            processes: processes.len() as u32,
            memory: split.background,
            is_unfolded: config.background,
        });
        if config.background {
            rows.extend(process_rows(processes, config.order));
        }
    }
    rows.extend(split.other.map(|memory| Row::Other { memory }));
    rows
}

/// The apps to hide, as indices. The one that uses the most always stays, and so do those that were
/// not measured.
fn small_apps(apps: &[AppInfo], used: u64) -> HashSet<usize> {
    if apps.len() <= MANY_APPS {
        return HashSet::new();
    }
    let largest = (0..apps.len()).max_by_key(|&index| apps[index].memory);
    let uses_little = |memory: u64| format::fraction(memory, used) < LITTLE;
    let small: HashSet<usize> = (0..apps.len())
        .filter(|&index| Some(index) != largest)
        .filter(|&index| apps[index].memory.is_some_and(uses_little))
        .collect();
    // The row that stands for them would take the place of a single one.
    if small.len() > 1 {
        small
    } else {
        HashSet::new()
    }
}

fn process_rows(processes: &[&ProcessInfo], order: Order<MemoryAppColumn>) -> Vec<Row> {
    let mut processes = processes.to_vec();
    processes.sort_by(|a, b| {
        compare((&a.name, a.own_bytes), (&b.name, b.own_bytes), order).then(a.pid.cmp(&b.pid))
    });
    let row = |(place, process): (usize, &ProcessInfo)| Row::Process {
        pid: process.pid,
        name: process.name.clone(),
        memory: process.own_bytes,
        is_odd: place % 2 == 1,
    };
    processes.into_iter().enumerate().map(row).collect()
}

fn compare(
    (a_name, a_memory): (&str, Option<u64>),
    (b_name, b_memory): (&str, Option<u64>),
    order: Order<MemoryAppColumn>,
) -> Ordering {
    match order.by {
        MemoryAppColumn::Name => order.directed(compare_names(a_name, b_name)),
        MemoryAppColumn::Memory => order.measured(a_memory, b_memory, u64::cmp),
    }
}

/// The name of each column, which orders the list by it.
fn header(order: Order<MemoryAppColumn>) -> Div {
    let title = |label: &'static str, column: MemoryAppColumn| {
        SortButton::new(label, label)
            .descending(order.descending_by(column))
            .on_click(move |_, _, cx| {
                AppConfig::update(cx, |app| app.memory.apps.order.choose(column));
            })
    };
    div()
        .flex_none()
        .flex()
        .justify_between()
        .type_style(type_scale::LABEL_MEDIUM)
        .child(title("Name", MemoryAppColumn::Name))
        .child(title("Memory", MemoryAppColumn::Memory).align_end())
}

/// What is to the left of a bar.
struct Indent;

impl Indent {
    const GAP: Pixels = px(12.);
    const FOLD: Pixels = px(24.);
    const AVATAR: Pixels = px(26.);
    /// In a narrower list, avatars would leave too little room for the names.
    const MIN_WIDTH_WITH_AVATARS: Pixels = px(360.);
}

impl Row {
    fn element(&self, used: u64, avatars: bool, cx: &App) -> Div {
        let muted = Theme::of(cx).on_surface_variant;
        // By what it is about, so that each bar glides from its own previous value.
        let bar = |id: String, label: SharedString, memory: Option<u64>| {
            let value = match memory {
                Some(memory) => {
                    let share = format::fraction(memory, used) * 100.;
                    format!("{} · {share:.1}%", format::bytes(memory)).into()
                }
                None => format::or_dash(None),
            };
            let share = memory.map_or(0., |memory| format::fraction(memory, used));
            MetricBar::new(SharedString::from(id), label, value, share)
        };
        let icon = |name: &'static str| {
            div()
                .size(Indent::AVATAR)
                .flex()
                .items_center()
                .justify_center()
                .child(Icon::new(name).size(px(18.)).color(muted))
        };
        let count = |processes: u32| Some(format::count(processes, "process", "processes"));

        let (selector, fold, avatar, content) = match self {
            Self::App {
                id,
                name,
                processes,
                memory,
                is_unfolded,
            } => {
                let app = id.clone();
                let selector = format!("memory-app-{id}");
                let name = SharedString::from(&**name);
                let fold = fold_button(&selector, *is_unfolded, move |config| config.fold(&app));
                let avatar = Avatar::new(name.clone()).size(Indent::AVATAR);
                let bar = bar(selector.clone(), name, *memory).detail(count(*processes));
                (
                    selector,
                    Some(fold),
                    Some(avatar.into_any_element()),
                    bar.into_any_element(),
                )
            }
            Self::Process {
                pid, name, memory, ..
            } => {
                let selector = format!("memory-process-{pid}");
                let bar = bar(selector.clone(), SharedString::from(&**name), *memory)
                    .detail(Some(pid.to_string().into()));
                (selector, None, None, bar.into_any_element())
            }
            Self::Shared { app, memory, .. } => {
                let selector = format!("memory-shared-{app}");
                let bar = bar(
                    selector.clone(),
                    "Shared between them".into(),
                    Some(*memory),
                );
                (selector, None, None, bar.into_any_element())
            }
            Self::NoProcesses => {
                let text = div()
                    .type_style(type_scale::BODY_SMALL)
                    .text_color(muted)
                    .child("No data");
                (
                    "memory-no-processes".to_owned(),
                    None,
                    None,
                    text.into_any_element(),
                )
            }
            Self::Small {
                apps,
                memory,
                is_unfolded,
            } => {
                let selector = "memory-small".to_owned();
                let shown = *is_unfolded;
                let fold = fold_button(&selector, shown, move |config| config.small = !shown);
                let label = format::count(*apps, "smaller app", "smaller apps");
                let bar = bar(selector.clone(), label, Some(*memory))
                    .detail(Some("under 5% each".into()));
                (
                    selector,
                    Some(fold),
                    Some(icon("blocks").into_any_element()),
                    bar.into_any_element(),
                )
            }
            Self::Background {
                processes,
                memory,
                is_unfolded,
            } => {
                let selector = "memory-background".to_owned();
                let shown = *is_unfolded;
                let fold = fold_button(&selector, shown, move |config| config.background = !shown);
                let bar =
                    bar(selector.clone(), "Background".into(), *memory).detail(count(*processes));
                (
                    selector,
                    Some(fold),
                    Some(icon("layers").into_any_element()),
                    bar.into_any_element(),
                )
            }
            Self::Other { memory } => {
                let selector = "memory-other".to_owned();
                let bar = bar(selector.clone(), "System and other".into(), Some(*memory))
                    .detail(Some("kernel, drivers, shared".into()));
                (
                    selector,
                    None,
                    Some(icon(MEMORY_ICON).into_any_element()),
                    bar.into_any_element(),
                )
            }
        };
        let row = div()
            .debug_selector(|| selector)
            .w_full()
            .h(ROW_HEIGHT)
            .flex()
            .items_center()
            .gap(Indent::GAP)
            .child(div().flex_none().size(Indent::FOLD).children(fold))
            .when(avatars, |row| {
                row.child(div().flex_none().size(Indent::AVATAR).children(avatar))
            })
            .child(div().flex_1().min_w_0().child(content));
        // Stripes instead of lines, so that what is under a row reads as part of it.
        list_row(row, cx).when_some(self.stripe(cx), |row, color| {
            row.bg(color).border_color(transparent_black())
        })
    }

    /// The background of what is under another row, in two colors that take turns.
    fn stripe(&self, cx: &App) -> Option<Hsla> {
        let scheme = Theme::of(cx);
        match self {
            Self::Process { is_odd, .. } | Self::Shared { is_odd, .. } => Some(if *is_odd {
                scheme.surface_container_highest
            } else {
                scheme.surface_container_high
            }),
            Self::NoProcesses => Some(scheme.surface_container_high),
            Self::App { .. }
            | Self::Small { .. }
            | Self::Background { .. }
            | Self::Other { .. } => None,
        }
    }
}

/// The arrow that shows what is under the row with this `selector`, or hides it.
fn fold_button(
    selector: &str,
    is_unfolded: bool,
    fold: impl Fn(&mut MemoryAppsConfig) + 'static,
) -> Div {
    let (icon, tooltip) = if is_unfolded {
        ("chevron-down", "Hide what it is made of")
    } else {
        ("chevron-right", "Show what it is made of")
    };
    let id = format!("fold-{selector}");
    div().debug_selector(|| id.clone()).child(
        IconButton::new(SharedString::from(id), icon)
            .size(Indent::FOLD)
            .tooltip(tooltip)
            .on_click(move |_, _, cx| AppConfig::update(cx, |app| fold(&mut app.memory.apps))),
    )
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;
    use monitor_core::{ProcessState, Timestamp};

    use super::*;
    use crate::{
        config::MemoryTab,
        layout::Page,
        time_machine::TimeMachine,
        views::{
            RootView,
            testing::{click, fake_app},
        },
    };

    fn app(id: &str, memory: impl Into<Option<u64>>, pids: impl Into<Option<Vec<u32>>>) -> AppInfo {
        AppInfo {
            id: id.into(),
            name: id.into(),
            processes: 1,
            pids: pids.into(),
            cpu: None,
            memory: memory.into(),
            gpu: None,
            network: None,
            live: None,
        }
    }

    fn process(pid: u32, own_bytes: impl Into<Option<u64>>) -> ProcessInfo {
        ProcessInfo {
            pid,
            name: format!("p{pid}").into(),
            parent: None,
            cpu: None,
            // Must not be used, since it includes what is shared.
            rss_bytes: 1 << 40,
            own_bytes: own_bytes.into(),
            state: ProcessState::Sleeping,
            live: None,
        }
    }

    /// Out of 1000 bytes in use.
    fn listed(
        apps: &[AppInfo],
        processes: &[ProcessInfo],
        change: impl FnOnce(&mut MemoryAppsConfig),
    ) -> (Split, Vec<String>) {
        let mut config = AppConfig::default().memory.apps;
        change(&mut config);
        let owners = Owners::new(apps, processes.iter());
        let split = Split::new(apps, &owners, 1000);
        let or_dash = |memory: Option<u64>| memory.map_or("-".to_owned(), |it| it.to_string());
        let describe = |row: Row| match row {
            Row::App { name, memory, .. } => format!("{name} {}", or_dash(memory)),
            Row::Process { pid, memory, .. } => format!(" {pid} {}", or_dash(memory)),
            Row::Shared { memory, .. } => format!(" shared {memory}"),
            Row::NoProcesses => " none".to_owned(),
            Row::Small { apps, memory, .. } => format!("{apps} small {memory}"),
            Row::Background {
                processes, memory, ..
            } => format!("background of {processes} {}", or_dash(memory)),
            Row::Other { memory } => format!("other {memory}"),
        };
        let rows = arrange(apps, &owners, split, 1000, &config);
        (split, rows.into_iter().map(describe).collect())
    }

    #[test]
    fn everything_in_use_is_accounted_for() {
        let apps = [app("a", 300, vec![1, 2]), app("b", 400, vec![3])];
        let processes = [
            process(1, 50),
            process(2, 200),
            process(3, 390),
            process(4, 100),
            process(5, 20),
            // A thread of the kernel.
            process(6, 0),
        ];
        let (split, rows) = listed(&apps, &processes, |config| {
            config.fold("a");
            config.background = true;
        });
        let expected = Split {
            apps: Some(700),
            background: Some(120),
            other: Some(180),
        };
        assert_eq!(split, expected);
        assert_eq!(
            rows,
            [
                "b 400",
                "a 300",
                " 2 200",
                " 1 50",
                " shared 50",
                "background of 2 120",
                " 4 100",
                " 5 20",
                "other 180",
            ]
        );
    }

    #[test]
    fn stripes_start_over_under_each_app() {
        let apps = [app("a", 300, vec![1, 2, 3]), app("b", 200, vec![4, 5])];
        let processes: Vec<_> = (1..=5).map(|pid| process(pid, 50)).collect();
        let mut config = AppConfig::default().memory.apps;
        config.fold("a");
        config.fold("b");
        let owners = Owners::new(&apps, processes.iter());
        let split = Split::new(&apps, &owners, 1000);
        let stripes: Vec<_> = arrange(&apps, &owners, split, 1000, &config)
            .iter()
            .map(|row| match row {
                Row::Process { is_odd, .. } | Row::Shared { is_odd, .. } => Some(*is_odd),
                _ => None,
            })
            .collect();
        let (even, odd) = (Some(false), Some(true));
        assert_eq!(
            stripes,
            // The last of each is what its processes share. Then comes what is not an app.
            [
                None, even, odd, even, odd, None, even, odd, even, None, None
            ]
        );
    }

    #[test]
    fn what_is_not_known_is_not_zero() {
        // As in recordings from before the memory of each process was its own.
        let old = [process(1, None), process(2, None)];
        let (split, rows) = listed(&[app("a", 300, vec![1])], &old, |config| config.fold("a"));
        assert_eq!(
            (split.apps, split.background, split.other),
            (Some(300), None, None)
        );
        assert_eq!(rows, ["a 300", " 1 -", "background of 1 -"]);

        // Some of the processes may belong to the app that does not say which ones it has.
        let apps = [app("a", None, None), app("b", 300, vec![1])];
        let (split, rows) = listed(&apps, &[process(1, 9), process(2, 9)], |config| {
            config.fold("a");
        });
        assert_eq!(
            (split.apps, split.background, split.other),
            (None, None, None)
        );
        assert_eq!(rows, ["b 300", "a -", " none"]);

        // Nothing was recorded about the processes.
        let (_, rows) = listed(&[app("a", 300, vec![1])], &[], |config| config.fold("a"));
        assert_eq!(rows, ["a 300", " none"]);
    }

    #[test]
    fn small_apps_are_folded_only_among_many() {
        let apps = |memory: &[u64]| -> Vec<AppInfo> {
            let app = |(index, memory): (usize, &u64)| app(&format!("a{index}"), *memory, None);
            memory.iter().enumerate().map(app).collect()
        };
        let rows =
            |memory: &[u64], small| listed(&apps(memory), &[], |config| config.small = small).1;
        assert_eq!(rows(&[10, 20, 30, 40, 100], false).len(), 5);
        let many = [10, 50, 49, 20, 100, 30];
        assert_eq!(rows(&many, false), ["a4 100", "a1 50", "4 small 109"]);
        assert_eq!(
            rows(&many, true),
            [
                "a4 100",
                "a1 50",
                "4 small 109",
                "a2 49",
                "a5 30",
                "a3 20",
                "a0 10"
            ]
        );
        // One alone would only be replaced, and the largest always stays.
        assert_eq!(rows(&[60, 70, 80, 90, 100, 1], false).len(), 6);
        assert_eq!(rows(&[1, 2, 3, 4, 5, 6], false), ["a5 6", "5 small 15"]);
    }

    #[test]
    fn both_columns_order_both_ways() {
        let apps = [
            app("b", 2, vec![]),
            app("C", None, vec![]),
            app("a", 3, vec![]),
        ];
        let rows =
            |by, descending| listed(&apps, &[], |config| config.order = Order { by, descending }).1;
        use MemoryAppColumn::*;
        assert_eq!(rows(Name, false), ["a 3", "b 2", "C -"]);
        assert_eq!(rows(Name, true), ["C -", "b 2", "a 3"]);
        // The one that was not measured is always last.
        assert_eq!(rows(Memory, false), ["b 2", "a 3", "C -"]);
        assert_eq!(rows(Memory, true), ["a 3", "b 2", "C -"]);
    }

    #[gpui::test]
    fn the_tab_lists_what_uses_the_memory(cx: &mut TestAppContext) {
        const BUSY: &str = "memory-app-org.example.Busy";
        let (hub, _engine, wakes) = cx.update(fake_app);
        cx.update(|cx| {
            AppConfig::update(cx, |app| {
                app.layout.show_alone(Page::Memory);
                app.appearance.reduced_motion = true;
            });
        });
        let (_root, cx) = cx.add_window_view(RootView::new);
        cx.run_until_parked();
        assert!(cx.debug_bounds("memory-apps").is_none());
        assert_eq!(hub.subscriber_count::<ProcessListSnapshot>(), 0);

        let tabs = cx.debug_bounds("memory-tabs").unwrap();
        let by_app = gpui::point(tabs.right() - px(20.), tabs.center().y);
        cx.simulate_click(by_app, gpui::Modifiers::default());
        cx.run_until_parked();
        assert_eq!(
            cx.update(|_, cx| cx.global::<AppConfig>().memory.tab),
            MemoryTab::Apps
        );
        assert!(cx.debug_bounds("memory-apps").is_some());
        assert!(cx.debug_bounds(BUSY).is_none(), "nothing is measured yet");
        for _ in ["memory", "apps", "processes"] {
            cx.update(|_, cx| hub.deliver_next(&wakes, cx));
        }
        cx.run_until_parked();
        assert!(cx.debug_bounds("memory-process-1").is_none());
        click("fold-memory-app-org.example.Busy", cx);
        let (app, process) = (
            cx.debug_bounds(BUSY).unwrap(),
            cx.debug_bounds("memory-process-1").unwrap(),
        );
        assert!(process.top() >= app.bottom());

        // Nothing was recorded at that moment.
        cx.update(|_, cx| {
            let machine = TimeMachine::global(cx);
            machine.update(cx, |machine, cx| machine.go_to(Timestamp::now(), cx));
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("memory-apps").is_some());
        assert!(cx.debug_bounds(BUSY).is_none());
        cx.update(|_, cx| {
            TimeMachine::global(cx).update(cx, |machine, cx| machine.go_live(cx));
            AppConfig::update(cx, |app| app.memory.tab = MemoryTab::Overview);
        });
        cx.run_until_parked();
        assert_eq!(hub.subscriber_count::<ProcessListSnapshot>(), 0);
    }
}
