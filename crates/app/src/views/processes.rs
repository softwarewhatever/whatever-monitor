use std::{borrow::Cow, cmp::Ordering, collections::HashSet, ops::Range, rc::Rc, sync::Arc};

use gpui::{
    AnyElement, App, Context, Div, Empty, Entity, IntoElement, MouseButton, Pixels, Render,
    ScrollStrategy, SharedString, Size, Subscription, UniformListScrollHandle, Window, div,
    prelude::*, px, uniform_list,
};
use monitor_core::{ProcessInfo, ProcessListSnapshot, ProcessState};
use monitor_design::{
    Emblem, EmblemState, IconButton, ShapeName, SortButton, TabularNumbers, TextField,
    TextFieldEvent, Theme, TypeScaleExt, type_scale,
};

use super::{
    control_menu::{menu_area, with_menu},
    page::{Heading, adaptive, compare_names, list_area, list_row, toggle, toggles},
    process_menu::ProcessMenu,
    process_tree::{Fold, Line, Usage, arrange},
};
use crate::{
    config::{AppConfig, ProcessColumn, ProcessOrder, ProcessesConfig},
    format,
    hub::{Hub, TopicSubscription},
    layout::Page,
};

pub struct ProcessesPage {
    processes: TopicSubscription<ProcessListSnapshot>,
    search: Entity<TextField>,
    /// What the field contains. Not in the config: after a restart, most processes would seem to be
    /// missing.
    query: SharedString,
    /// The PIDs whose branch of the tree is hidden. Not in the config: after a restart, they may
    /// belong to other processes.
    folded: HashSet<u32>,
    listing: Option<Listing>,
    scroll: UniformListScrollHandle,
    menu: Entity<ProcessMenu>,
    _search: Subscription,
}

impl ProcessesPage {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let page = cx.weak_entity();
        let search = cx.new(|cx| {
            let field = cx.weak_entity();
            TextField::new(cx)
                .compact()
                .icon("search")
                .placeholder("Search name or PID")
                .trailing(move |_, cx| {
                    let is_empty = page
                        .upgrade()
                        .is_none_or(|page| page.read(cx).query.is_empty());
                    if is_empty {
                        return Empty.into_any_element();
                    }
                    let field = field.clone();
                    div()
                        .debug_selector(|| "clear-search".into())
                        .child(
                            IconButton::new("clear-search", "x")
                                .size(px(24.))
                                .tooltip("Clear")
                                .on_click(move |_, _, cx| {
                                    // Fails only if the page is already closing.
                                    let _ = field.update(cx, |field, cx| field.set_text("", cx));
                                }),
                        )
                        .into_any_element()
                })
        });
        Self {
            processes: cx.global::<Hub>().clone().subscribe(cx),
            _search: cx.subscribe(&search, Self::on_search),
            search,
            query: SharedString::default(),
            folded: HashSet::new(),
            listing: None,
            scroll: UniformListScrollHandle::new(),
            menu: cx.new(ProcessMenu::new),
        }
    }

    fn on_search(
        &mut self,
        field: Entity<TextField>,
        event: &TextFieldEvent,
        cx: &mut Context<Self>,
    ) {
        match event {
            TextFieldEvent::Changed(text) => {
                self.query = text.clone();
                cx.notify();
            }
            TextFieldEvent::Cancelled => field.update(cx, |field, cx| field.set_text("", cx)),
            TextFieldEvent::Submitted(_) => {}
        }
    }

    /// Hides what is under a process in the tree, or shows it again.
    fn fold(&mut self, pid: u32, cx: &mut Context<Self>) {
        if !self.folded.remove(&pid) {
            self.folded.insert(pid);
        }
        // It is out of date, but what is wanted has not changed: the list must not scroll.
        self.listing = None;
        cx.notify();
    }

    /// The processes to list, or `None` if there is no data.
    fn listing(&mut self, config: ProcessesConfig, cx: &App) -> Option<&Listing> {
        let Some(list) = self.processes.latest(cx) else {
            self.listing = None;
            return None;
        };
        let wanted = Wanted {
            order: config.order,
            tree: config.tree,
            // Hiding the field must not leave its filter behind.
            query: if config.search {
                self.query.trim().to_lowercase()
            } else {
                String::new()
            },
        };
        let previous = self.listing.take();
        if previous.as_ref().is_some_and(|old| old.wanted != wanted) {
            self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        }
        let listing = match previous {
            Some(old) if old.wanted == wanted && Arc::ptr_eq(&old.list, &list) => old,
            _ => Listing::new(list, wanted, &self.folded),
        };
        Some(self.listing.insert(listing))
    }

    fn content(&mut self, size: Size<Pixels>, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let config = cx.global::<AppConfig>().processes;
        let columns = Columns::new(config, size.width);
        let scroll = self.scroll.clone();
        let menu = config.controls.then(|| self.menu.clone());
        let page = cx.entity();
        let mut summary = SharedString::from("No data");
        let list = self.listing(config, cx).map(|listing| {
            let (found, total) = (listing.found, listing.list.processes.len());
            let count = if listing.wanted.query.is_empty() {
                format!("{total} total")
            } else {
                format!("{found} of {total}")
            };
            summary = if listing.lacks_tree() {
                format!("{count} · tree not recorded").into()
            } else {
                count.into()
            };
            if found == 0 && total > 0 {
                no_match(cx).into_any_element()
            } else {
                listing
                    .element(columns, &scroll, menu, page)
                    .into_any_element()
            }
        });
        let toggles = toggles(
            [
                columns
                    .pid
                    .map(|on| toggle("PID", on, |app, on| app.processes.pid = on)),
                columns
                    .state
                    .map(|on| toggle("State", on, |app, on| app.processes.state = on)),
                Some(toggle("Tree", config.tree, |app, on| {
                    app.processes.tree = on;
                })),
                Some(toggle("Search", config.search, |app, on| {
                    app.processes.search = on;
                })),
                Some(toggle("Controls", config.controls, |app, on| {
                    app.processes.controls = on;
                })),
            ]
            .into_iter()
            .flatten(),
        );

        div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                Heading {
                    page: Page::Processes,
                    state: EmblemState::of_known(list.is_some()),
                    details: vec![summary],
                    value: None,
                }
                .element(size.width, cx),
            )
            .child(toggles.items_center().when(config.search, |row| {
                row.child(
                    div()
                        .debug_selector(|| "process-search".into())
                        .flex_1()
                        // On a line of its own if there is less room than this.
                        .min_w(px(200.))
                        .max_w(px(360.))
                        .ml_auto()
                        .child(self.search.clone()),
                )
            }))
            .child(header(columns, config.order))
            .children(list)
            .child(self.menu.clone())
    }
}

impl Render for ProcessesPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        adaptive(cx, Self::content)
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Wanted {
    order: ProcessOrder,
    tree: bool,
    /// In lowercase.
    query: String,
}

/// The processes of one snapshot that were searched for, in order. Kept between renders, because
/// the page also redraws when only the caret of the search field blinks.
struct Listing {
    list: Arc<ProcessListSnapshot>,
    wanted: Wanted,
    lines: Rc<[Line]>,
    /// How many processes were searched for. In a tree, there may be more lines, or fewer.
    found: usize,
}

impl Listing {
    fn new(list: Arc<ProcessListSnapshot>, wanted: Wanted, folded: &HashSet<u32>) -> Self {
        let processes = &list.processes;
        let is_match = |process: &ProcessInfo| matches(process, &wanted.query);
        let found = processes.iter().filter(|process| is_match(process)).count();
        let lines = if wanted.tree {
            // Nothing that was searched for may be hidden.
            let folded = wanted.query.is_empty().then_some(folded);
            arrange(processes, is_match, folded, |a, b| {
                compare(a, b, wanted.order)
            })
        } else {
            let mut lines: Vec<Line> = processes
                .iter()
                .enumerate()
                .filter(|(_, process)| is_match(process))
                .map(|(index, process)| Line {
                    index,
                    depth: 0,
                    fold: Fold::Never,
                    usage: Usage::of(process),
                    is_match: true,
                })
                .collect();
            // Stable, so equal ones stay in the order of the snapshot: busiest first.
            lines.sort_by(|a, b| {
                let [a, b] = [a, b].map(|line| (&processes[line.index], line.usage));
                compare(a, b, wanted.order)
            });
            lines
        };
        Self {
            lines: lines.into(),
            found,
            list,
            wanted,
        }
    }

    /// Whether a tree is wanted, but the recording is from before parents were recorded.
    fn lacks_tree(&self) -> bool {
        let processes = &self.list.processes;
        self.wanted.tree
            && !processes.is_empty()
            && processes.iter().all(|process| process.parent.is_none())
    }

    /// Only the visible rows are built. A click on one opens the `menu`, if there is one.
    fn element(
        &self,
        columns: Columns,
        scroll: &UniformListScrollHandle,
        menu: Option<Entity<ProcessMenu>>,
        page: Entity<ProcessesPage>,
    ) -> impl IntoElement + use<> {
        let (list, lines) = (self.list.clone(), self.lines.clone());
        let pressed = menu.clone();
        let rows = uniform_list(
            "processes",
            lines.len(),
            move |range: Range<usize>, _: &mut Window, cx: &mut App| {
                lines[range]
                    .iter()
                    .map(|line| {
                        let process = &list.processes[line.index];
                        let row = list_row(row(process, line, columns, &page, cx), cx);
                        match &menu {
                            // Those of the past cannot be acted on.
                            Some(menu) if process.live.is_some() => {
                                with_menu(row, process, menu, cx).into_any_element()
                            }
                            _ => row.into_any_element(),
                        }
                    })
                    .collect()
            },
        )
        .track_scroll(scroll)
        .size_full();
        list_area().when_some(pressed, menu_area).child(rows)
    }
}

/// Whether the name contains `query`, or the PID starts with it. `query` must be in lowercase.
fn matches(process: &ProcessInfo, query: &str) -> bool {
    query.is_empty()
        || process.name.to_lowercase().contains(query)
        || process.pid.to_string().starts_with(query)
}

/// Orders two processes, given what counts as used by each.
fn compare(
    (a, a_usage): (&ProcessInfo, Usage),
    (b, b_usage): (&ProcessInfo, Usage),
    order: ProcessOrder,
) -> Ordering {
    match order.by {
        ProcessColumn::Pid => order.directed(a.pid.cmp(&b.pid)),
        // Those with the same name would otherwise swap places whenever their CPU usage changes.
        ProcessColumn::Name => order
            .directed(compare_names(&a.name, &b.name))
            .then(a.pid.cmp(&b.pid)),
        ProcessColumn::State => order.directed(state_label(a.state).cmp(&state_label(b.state))),
        ProcessColumn::Cpu => order.measured(a_usage.cpu, b_usage.cpu, f32::total_cmp),
        ProcessColumn::Memory => order.directed(a_usage.memory.cmp(&b_usage.memory)),
    }
}

fn no_match(cx: &App) -> Div {
    div()
        .debug_selector(|| "no-match".into())
        .flex_1()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap_4()
        .type_style(type_scale::BODY_MEDIUM)
        .text_color(Theme::of(cx).on_surface_variant)
        .child(Emblem::new("no-match", "search", ShapeName::Puffy).size(px(72.)))
        .child("No process matches")
}

/// Whether to show each optional column, or `None` if there is no room for it.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Columns {
    pid: Option<bool>,
    state: Option<bool>,
    /// How far names may be indented, or `None` if the list is not a tree.
    max_indent: Option<Pixels>,
}

impl Columns {
    const GAP: Pixels = px(12.);
    const MIN_NAME: Pixels = px(96.);
    const PID: Pixels = px(72.);
    const STATE: Pixels = px(80.);
    const CPU: Pixels = px(64.);
    const MEMORY: Pixels = px(84.);

    fn new(config: ProcessesConfig, width: Pixels) -> Self {
        let mut room = width - Self::MIN_NAME - Self::CPU - Self::MEMORY - Self::GAP * 2.;
        let mut fit = |column: Pixels, shown: bool| {
            let needed = column + Self::GAP;
            let fits = room >= needed;
            if fits && shown {
                room -= needed;
            }
            fits.then_some(shown)
        };
        let pid = fit(Self::PID, config.pid);
        let state = fit(Self::STATE, config.state);
        // Nothing limits how deep a tree goes, and the names must stay readable.
        let max_indent = (Self::MIN_NAME + room.max(px(0.))) / 3.;
        Self {
            pid,
            state,
            max_indent: config.tree.then_some(max_indent),
        }
    }

    /// Lays out the header and every process alike.
    fn row(self, [pid, name, state, cpu, memory]: [AnyElement; 5]) -> Div {
        let column = |width: Pixels, cell: AnyElement| div().flex_none().w(width).child(cell);
        div()
            .w_full()
            .flex()
            .items_center()
            .gap(Self::GAP)
            .when(self.pid == Some(true), |row| {
                row.child(column(Self::PID, pid))
            })
            .child(div().flex_1().min_w_0().child(name))
            .when(self.state == Some(true), |row| {
                row.child(column(Self::STATE, state))
            })
            .child(column(Self::CPU, cpu).text_right())
            .child(column(Self::MEMORY, memory).text_right())
    }
}

/// The name of each column, which orders the list by it.
fn header(columns: Columns, order: ProcessOrder) -> Div {
    let title = |label: &'static str, column: ProcessColumn| {
        let button = SortButton::new(label, label)
            .descending(order.descending_by(column))
            .on_click(move |_, _, cx| {
                AppConfig::update(cx, |app| app.processes.order.choose(column));
            });
        let is_number = matches!(column, ProcessColumn::Cpu | ProcessColumn::Memory);
        if is_number {
            button.align_end().into_any_element()
        } else {
            button.into_any_element()
        }
    };
    columns
        .row([
            title("PID", ProcessColumn::Pid),
            title("Name", ProcessColumn::Name),
            title("State", ProcessColumn::State),
            title("CPU", ProcessColumn::Cpu),
            title("Memory", ProcessColumn::Memory),
        ])
        .flex_none()
        .type_style(type_scale::LABEL_MEDIUM)
}

fn row(
    process: &ProcessInfo,
    line: &Line,
    columns: Columns,
    page: &Entity<ProcessesPage>,
    cx: &App,
) -> Div {
    let pid = process.pid;
    let name = div().truncate().child(SharedString::from(&*process.name));
    let name = match columns.max_indent {
        Some(max_indent) => branch(name, pid, line, max_indent, page, cx),
        None => name,
    };
    columns
        .row([
            pid.to_string().into_any_element(),
            name.into_any_element(),
            SharedString::from(state_label(process.state)).into_any_element(),
            format::percent(line.usage.cpu, 1).into_any_element(),
            format::bytes(line.usage.memory).into_any_element(),
        ])
        .debug_selector(|| format!("process-{pid}"))
        .h(px(36.))
        .type_style(type_scale::BODY_MEDIUM)
        .tabular_numbers()
        .when(!line.is_match, |row| {
            row.text_color(Theme::of(cx).on_surface_variant)
        })
}

/// A name in the tree, with a button to fold what is under it.
fn branch(
    name: Div,
    pid: u32,
    line: &Line,
    max_indent: Pixels,
    page: &Entity<ProcessesPage>,
    cx: &App,
) -> Div {
    const INDENT: Pixels = px(16.);
    const BUTTON: Pixels = px(24.);
    let (icon, tooltip) = match line.fold {
        Fold::Never => (None, ""),
        Fold::Open => (Some("chevron-down"), "Hide what it started"),
        Fold::Closed(_) => (Some("chevron-right"), "Show what it started"),
    };
    let button = icon.map(|icon| {
        let page = page.clone();
        IconButton::new(("fold", pid as usize), icon)
            .size(BUTTON)
            .tooltip(tooltip)
            .on_click(move |_, _, cx| page.update(cx, |page, cx| page.fold(pid, cx)))
    });
    let hidden = match line.fold {
        Fold::Closed(count) => Some(
            div()
                .flex_none()
                .type_style(type_scale::BODY_SMALL)
                .text_color(Theme::of(cx).on_surface_variant)
                .child(format!("+{count}")),
        ),
        Fold::Never | Fold::Open => None,
    };
    div()
        .flex()
        .items_center()
        .gap_1()
        .pl((INDENT * line.depth as f32).min(max_indent))
        .child(
            div()
                .debug_selector(|| format!("fold-{pid}"))
                .flex_none()
                .size(BUTTON)
                // Otherwise, it would also click the row.
                .when(button.is_some(), |space| {
                    space.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                })
                .children(button),
        )
        .child(name.min_w_0())
        .children(hidden)
}

fn state_label(state: ProcessState) -> Cow<'static, str> {
    match state {
        ProcessState::Running => "Running".into(),
        ProcessState::Sleeping => "Sleeping".into(),
        ProcessState::DiskSleep => "Disk wait".into(),
        ProcessState::Stopped => "Stopped".into(),
        ProcessState::Zombie => "Zombie".into(),
        ProcessState::Idle => "Idle".into(),
        ProcessState::Other(letter) => letter.to_string().into(),
    }
}

#[cfg(test)]
mod tests {
    use gpui::{Modifiers, TestAppContext, VisualTestContext, size};

    use monitor_core::Timestamp;

    use super::*;
    use crate::time_machine::TimeMachine;
    use crate::views::{
        RootView,
        testing::{click, fake_app},
    };

    #[test]
    fn optional_columns_need_room() {
        let both = AppConfig::default().processes;
        assert!(both.pid && both.state);
        let columns = |config, width: f32| {
            let Columns { pid, state, .. } = Columns::new(config, px(width));
            (pid, state)
        };
        assert_eq!(columns(both, 800.), (Some(true), Some(true)));
        assert_eq!(columns(both, 380.), (Some(true), None));
        assert_eq!(columns(both, 280.), (None, None));
        // Hiding one makes room for the other.
        let no_pid = ProcessesConfig { pid: false, ..both };
        assert_eq!(columns(no_pid, 380.), (Some(false), Some(true)));
    }

    /// The PIDs that are listed.
    fn listed(order: ProcessOrder, query: &str) -> Vec<u32> {
        let process = |pid, name: &str, cpu, rss_bytes, state| ProcessInfo {
            pid,
            name: name.into(),
            parent: None,
            cpu,
            rss_bytes,
            own_bytes: None,
            state,
            live: None,
        };
        let processes = vec![
            process(30, "Firefox", Some(50.), 10, ProcessState::Running),
            process(4, "bash", Some(2.), 40, ProcessState::Sleeping),
            process(300, "firefox", Some(0.), 30, ProcessState::Sleeping),
            process(21, "h264-worker", None, 20, ProcessState::Idle),
        ];
        let list = Arc::new(ProcessListSnapshot { processes });
        let query = query.to_owned();
        let wanted = Wanted {
            order,
            tree: false,
            query,
        };
        let listing = Listing::new(list, wanted, &HashSet::new());
        let pid = |line: &Line| listing.list.processes[line.index].pid;
        listing.lines.iter().map(pid).collect()
    }

    #[test]
    fn every_column_orders_both_ways() {
        use ProcessColumn::*;
        for (by, ascending, descending) in [
            (Pid, [4, 21, 30, 300], [300, 30, 21, 4]),
            (Name, [4, 30, 300, 21], [21, 30, 300, 4]),
            (State, [21, 30, 4, 300], [4, 300, 30, 21]),
            // The one that was not measured is always last.
            (Cpu, [300, 4, 30, 21], [30, 4, 300, 21]),
            (Memory, [30, 21, 300, 4], [4, 300, 21, 30]),
        ] {
            for (descending, expected) in [(false, ascending), (true, descending)] {
                let order = ProcessOrder { by, descending };
                assert_eq!(listed(order, ""), expected, "{order:?}");
            }
        }
    }

    #[test]
    fn choosing_the_same_column_turns_the_order_around() {
        let mut order = ProcessOrder::by(ProcessColumn::Cpu);
        assert!(order.descending);
        order.choose(ProcessColumn::Cpu);
        assert!(!order.descending);
        order.choose(ProcessColumn::Name);
        assert_eq!(order, ProcessOrder::by(ProcessColumn::Name));
        assert!(!order.descending);
    }

    #[test]
    fn searches_names_and_the_start_of_pids() {
        let found = |query| listed(ProcessOrder::by(ProcessColumn::Pid), query);
        assert_eq!(found("fire"), [30, 300]);
        assert_eq!(found("30"), [30, 300]);
        assert_eq!(found("300"), [300]);
        // In a name, but only at the end of a PID.
        assert_eq!(found("4"), [4, 21]);
        assert!(found("nothing").is_empty());
    }

    #[gpui::test]
    fn the_list_is_ordered_and_searched_by_its_controls(cx: &mut TestAppContext) {
        let (hub, _engine, wakes) = cx.update(fake_app);
        cx.update(|cx| AppConfig::update(cx, |app| app.layout.show_alone(Page::Processes)));
        let (_root, cx) = cx.add_window_view(RootView::new);
        cx.update(|_, cx| hub.deliver_next(&wakes, cx));
        cx.run_until_parked();
        let shows = |selector: &'static str, cx: &mut VisualTestContext| {
            cx.run_until_parked();
            cx.debug_bounds(selector).is_some()
        };
        assert!(shows("process-1", cx) && !shows("process-5000", cx));

        // Ascending first.
        click("sort-PID", cx);
        assert!(shows("process-1", cx));
        click("sort-PID", cx);
        assert!(shows("process-5000", cx) && !shows("process-1", cx));

        click("process-search", cx);
        cx.simulate_input("123");
        assert!(shows("process-123", cx) && shows("process-1239", cx));
        assert!(!shows("process-5000", cx));
        cx.simulate_input("x");
        assert!(shows("no-match", cx));
        cx.simulate_keystrokes("escape");
        assert!(shows("process-5000", cx) && !shows("clear-search", cx));

        cx.simulate_input("123");
        assert!(!shows("process-5000", cx));
        click("clear-search", cx);
        assert!(shows("process-5000", cx));

        // Without the field, nothing is filtered.
        cx.simulate_input("123");
        assert!(!shows("process-5000", cx));
        click("toggle-Search", cx);
        assert!(shows("process-5000", cx) && !shows("process-search", cx));
    }

    #[test]
    fn says_if_the_tree_was_not_recorded() {
        let lacks_tree = |tree, parent| {
            let process = ProcessInfo {
                pid: 5,
                name: "test".into(),
                parent,
                cpu: None,
                rss_bytes: 0,
                own_bytes: None,
                state: ProcessState::Sleeping,
                live: None,
            };
            let list = ProcessListSnapshot {
                processes: vec![process],
            };
            let wanted = Wanted {
                order: ProcessOrder::by(ProcessColumn::Cpu),
                tree,
                query: String::new(),
            };
            let listing = Listing::new(list.into(), wanted, &HashSet::new());
            assert_eq!(listing.lines.len(), 1, "it is listed anyway");
            listing.lacks_tree()
        };
        assert!(lacks_tree(true, None));
        assert!(!lacks_tree(true, Some(0)));
        assert!(!lacks_tree(false, None));
    }

    #[gpui::test]
    fn the_tree_folds_without_opening_the_menu(cx: &mut TestAppContext) {
        let (hub, _engine, wakes) = cx.update(fake_app);
        cx.update(|cx| AppConfig::update(cx, |app| app.layout.show_alone(Page::Processes)));
        let (_root, cx) = cx.add_window_view(RootView::new);
        cx.update(|_, cx| hub.deliver_next(&wakes, cx));
        cx.run_until_parked();
        let shows = |selector: &'static str, cx: &mut VisualTestContext| {
            cx.debug_bounds(selector).is_some()
        };
        assert!(shows("process-3", cx) && !shows("fold-2", cx));

        // Each process started the next one.
        click("toggle-Tree", cx);
        let left = |selector, cx: &mut VisualTestContext| cx.debug_bounds(selector).unwrap().left();
        assert!(left("fold-1", cx) < left("fold-2", cx));
        click("fold-2", cx);
        assert!(shows("process-2", cx) && !shows("process-3", cx));
        assert!(!shows("process-menu-End", cx));

        // What is searched for shows even if it is folded, with those it is under.
        click("process-search", cx);
        cx.simulate_input("4");
        cx.run_until_parked();
        assert!(shows("process-1", cx) && shows("process-4", cx));
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(!shows("process-4", cx));

        click("fold-2", cx);
        assert!(shows("process-3", cx));
        click("fold-2", cx);
        click("toggle-Tree", cx);
        assert!(
            shows("process-3", cx),
            "nothing stays hidden without the tree"
        );
    }

    #[gpui::test]
    fn a_click_offers_to_act_on_a_live_process(cx: &mut TestAppContext) {
        let (hub, _engine, wakes) = cx.update(fake_app);
        cx.update(|cx| {
            AppConfig::update(cx, |app| {
                app.layout.show_alone(Page::Processes);
                app.appearance.reduced_motion = true;
            });
        });
        let (_root, cx) = cx.add_window_view(RootView::new);
        cx.update(|_, cx| hub.deliver_next(&wakes, cx));
        cx.run_until_parked();
        let is_open = |cx: &mut VisualTestContext| cx.debug_bounds("process-menu-End").is_some();
        // Each process started the next one, up to 5000.
        const KILL_TREE: &str = "process-menu-Kill tree (4999)";

        click("process-2", cx);
        assert!(is_open(cx) && cx.debug_bounds(KILL_TREE).is_some());
        cx.simulate_keystrokes("escape");
        assert!(!is_open(cx));

        // A click outside only closes it.
        click("process-2", cx);
        click("process-1", cx);
        assert!(!is_open(cx));
        click("process-1", cx);
        assert!(is_open(cx));
        cx.simulate_keystrokes("escape");

        // It takes a second click to do harm.
        click("process-2", cx);
        // Leaving it would take back the first click.
        let item = cx.debug_bounds(KILL_TREE).unwrap().center();
        cx.simulate_mouse_move(item, None, Modifiers::default());
        click(KILL_TREE, cx);
        assert!(is_open(cx));
        click(KILL_TREE, cx);
        assert!(!is_open(cx));

        // Going to the past closes it, and it does not open there.
        click("process-2", cx);
        cx.update(|_, cx| {
            let machine = TimeMachine::global(cx);
            machine.update(cx, |machine, cx| machine.go_to(Timestamp::now(), cx));
        });
        cx.run_until_parked();
        assert!(!is_open(cx));
        if cx.debug_bounds("process-2").is_some() {
            click("process-2", cx);
            assert!(!is_open(cx));
        }
        cx.update(|_, cx| {
            TimeMachine::global(cx).update(cx, |machine, cx| machine.go_live(cx));
        });
    }

    #[gpui::test]
    fn without_controls_a_click_does_nothing(cx: &mut TestAppContext) {
        let (hub, _engine, wakes) = cx.update(fake_app);
        cx.update(|cx| AppConfig::update(cx, |app| app.layout.show_alone(Page::Processes)));
        let (_root, cx) = cx.add_window_view(RootView::new);
        cx.update(|_, cx| hub.deliver_next(&wakes, cx));
        cx.run_until_parked();
        click("toggle-Controls", cx);
        click("process-2", cx);
        assert!(cx.debug_bounds("process-menu-End").is_none());
    }

    #[gpui::test]
    fn the_search_gets_its_own_line_in_a_narrow_page(cx: &mut TestAppContext) {
        let _app = cx.update(fake_app);
        cx.update(|cx| AppConfig::update(cx, |app| app.layout.show_alone(Page::Processes)));
        let (_root, cx) = cx.add_window_view(RootView::new);
        for (width, own_line) in [(1000., false), (420., true)] {
            cx.simulate_resize(size(px(width), px(800.)));
            cx.run_until_parked();
            let toggle = cx.debug_bounds("toggle-Search").unwrap();
            let search = cx.debug_bounds("process-search").unwrap();
            assert_eq!(search.top() >= toggle.bottom(), own_line, "{width} px wide");
        }
    }
}
