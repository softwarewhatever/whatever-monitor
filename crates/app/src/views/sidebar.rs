//! The navigation rail, and what it shows of each page while it is expanded.

use std::{collections::HashMap, sync::Arc, time::Duration};

use gpui::{
    AnyView, App, Context, IntoElement, Pixels, Render, SharedString, StyleRefinement,
    Subscription, Task, Window, div, prelude::*, px,
};
use monitor_core::{CpuHistory, Recordable};
use monitor_design::{
    ChartClass, ChartStyle, Destination, IconButton, LAPTOP_ICON, NavMachine, NavRail, RailPreview,
    Series, Theme, WindowFrame, series_color,
};

use super::{
    chart::{PageChart, Plotted},
    root::RootView,
    workspace::Workspace,
};
use crate::{
    backend::ConnectionState,
    config::AppConfig,
    format,
    hub::{Hub, TopicSubscription},
    layout::Page,
    servers::{self, ServerManager},
    time_machine::TimeMachine,
};

/// Between the pages and the edge of the window.
pub const MARGIN: Pixels = px(8.);

/// Whether the pages still get the width they need next to the expanded sidebar.
fn has_room(window: &Window, cx: &App) -> bool {
    let pages = Workspace::min_width(&cx.global::<AppConfig>().layout);
    WindowFrame::content_size(window).width >= NavRail::EXPANDED_WIDTH + pages + MARGIN
}

/// Whether it shows the charts: the user wants them and there is room.
pub fn is_expanded(window: &Window, cx: &App) -> bool {
    cx.global::<AppConfig>().expanded_sidebar && has_room(window, cx)
}

/// How wide the sidebar is now.
pub fn width(window: &Window, cx: &App) -> Pixels {
    NavRail::width(is_expanded(window, cx))
}

/// What the sidebar shows of each machine whose pages are open. The previews exist only while they are
/// seen, so collapsing the sidebar ends their subscriptions.
#[derive(Default)]
pub struct Sidebar {
    previews: HashMap<String, MachinePreviews>,
}

struct MachinePreviews {
    hub: Hub,
    /// One for each page that has one.
    views: Vec<Option<AnyView>>,
    /// Set while the list closes. Without its previews, the charts would turn into icons before they
    /// are gone.
    leaving: Option<Task<()>>,
}

impl MachinePreviews {
    /// By then, less than a pixel is left of a list that closes.
    const LEAVE_DURATION: Duration = Duration::from_millis(500);

    fn new(hub: Hub, cx: &mut App) -> Self {
        let pages = servers::available_pages(cx);
        Self {
            views: pages.iter().map(|page| page.preview(&hub, cx)).collect(),
            hub,
            leaving: None,
        }
    }
}

impl Sidebar {
    /// Builds the previews of the machines in `open`, and lets go of the others.
    fn follow(&mut self, open: Vec<(String, Hub)>, is_animated: bool, cx: &mut Context<RootView>) {
        self.previews.retain(|id, previews| {
            if open.iter().any(|(open, _)| open == id) {
                return true;
            }
            if is_animated && previews.leaving.is_none() {
                let id = id.clone();
                previews.leaving = Some(cx.spawn(async move |root, cx| {
                    let duration = MachinePreviews::LEAVE_DURATION;
                    cx.background_executor().timer(duration).await;
                    // Fails only if the window was closed meanwhile.
                    let _ = root.update(cx, |root, cx| {
                        root.sidebar.previews.remove(&id);
                        cx.notify();
                    });
                }));
            }
            is_animated
        });
        for (id, hub) in open {
            match self.previews.get_mut(&id) {
                // It may have been leaving.
                Some(previews) if previews.hub.is_same(&hub) => previews.leaving = None,
                _ => {
                    self.previews.insert(id, MachinePreviews::new(hub, cx));
                }
            }
        }
    }

    /// The pages about all machines, and those of each machine ("My PC" and any remote servers).
    pub fn rail(
        &mut self,
        window: &Window,
        cx: &mut Context<RootView>,
        on_add_server: impl Fn(&mut Window, &mut App) + 'static,
    ) -> NavRail {
        let expanded = is_expanded(window, cx);
        let config = cx.global::<AppConfig>();
        let is_animated = expanded && !config.appearance.reduced_motion;
        let servers = config.servers.clone();
        let selected_id = servers.selected.clone();
        let pages = servers::available_pages(cx);
        let manager = ServerManager::global(cx);
        // Only charts are worth seeing of several machines at once, and only if they keep running.
        let shows_all = expanded && servers.keep_connected;
        let is_open =
            |id: &str| (id == selected_id || shows_all) && !servers.collapsed.contains(id);
        let server_entries = servers.all();
        let with_previews = server_entries
            .iter()
            .filter(|entry| expanded && is_open(&entry.id))
            .filter_map(|entry| Some((entry.id.clone(), manager.read(cx).hub(&entry.id)?.clone())))
            .collect();
        self.follow(with_previews, is_animated, cx);
        let layout = cx.global::<AppConfig>().layout;
        let scheme = *Theme::of(cx);

        let destination = |page: Page, selected, preview| Destination {
            label: if expanded {
                page.label()
            } else {
                page.rail_label()
            },
            icon: page.icon(),
            selected,
            preview,
        };
        let pinned = Page::GLOBAL.map(|page| destination(page, layout.shows(page), None));
        let machines = server_entries.into_iter().map(|entry| {
            let is_selected = entry.id == selected_id;
            let status_color = match manager.read(cx).connection_state(&entry.id, cx) {
                None => scheme.outline,
                Some(ConnectionState::Connected) => scheme.primary,
                Some(
                    ConnectionState::Connecting
                    | ConnectionState::Installing(_)
                    | ConnectionState::Reconnecting(_),
                ) => scheme.tertiary,
                // It stays like this until the user does something.
                Some(ConnectionState::NeedsInstall { .. } | ConnectionState::Disconnected(_)) => {
                    scheme.error
                }
            };
            let is_open = is_open(&entry.id);
            let previews = self.previews.get(&entry.id);
            let destinations = pages.iter().enumerate().map(|(index, &page)| {
                let preview = previews.and_then(|previews| previews.views.get(index)?.clone());
                let preview = preview.map(|preview| {
                    let style = StyleRefinement::default().size_full();
                    preview.cached(style).into_any_element()
                });
                destination(page, is_selected && layout.shows(page), preview)
            });
            NavMachine {
                id: entry.id.into(),
                label: entry.name.into(),
                icon: if entry.is_local {
                    LAPTOP_ICON
                } else {
                    "terminal"
                },
                selected: is_selected,
                expanded: is_open,
                status_color: Some(status_color),
                has_menu: !entry.is_local,
                destinations: destinations.collect(),
            }
        });

        let add_btn_expanded = div().debug_selector(|| "add-server".into()).child(
            IconButton::new("add-server", "plus")
                .tooltip("Add server")
                .on_click(move |_, window, cx| on_add_server(window, cx)),
        );

        let on_select_machine = |id: SharedString, _: &mut Window, cx: &mut App| {
            AppConfig::update(cx, |app| app.servers.select_or_toggle(&id));
        };
        NavRail::machines(machines, on_select_machine, |id, index, _, cx| {
            if let Some((machine, page)) = clicked(id, index, cx) {
                AppConfig::update(cx, |app| {
                    if let Some(id) = machine {
                        app.servers.selected = id.to_string();
                    }
                    app.layout.show_alone(page);
                });
            }
        })
        .pinned(pinned)
        .expanded(expanded)
        .header(toggle(expanded, has_room(window, cx)))
        .header_trailing(add_btn_expanded)
    }
}

/// The page of a destination of the rail, and the machine that it is about unless it is about all of
/// them.
pub fn clicked(id: SharedString, index: usize, cx: &App) -> Option<(Option<SharedString>, Page)> {
    if id == NavRail::PINNED {
        Some((None, *Page::GLOBAL.get(index)?))
    } else {
        Some((Some(id), *servers::available_pages(cx).get(index)?))
    }
}

/// Without room to expand, it could do nothing.
fn toggle(expanded: bool, has_room: bool) -> impl IntoElement {
    let label = if expanded {
        "Hide charts"
    } else {
        "Show charts"
    };
    div().debug_selector(|| "toggle-sidebar".into()).child(
        IconButton::new("toggle-sidebar", "panel-left")
            .tooltip(label)
            .disabled(!has_room)
            .on_click(move |_, _, cx| {
                AppConfig::update(cx, |app| app.expanded_sidebar = !expanded);
            }),
    )
}

/// What a page has to say in little space.
pub struct Summary {
    /// That of the page's chart.
    pub style: ChartStyle,
    /// Each with the [`series_color`] it has if it is not alone.
    pub lines: Vec<(Arc<[Option<f32>]>, usize)>,
    /// How many samples were ever added to the lines.
    pub end: u64,
    pub reading: SharedString,
}

impl Summary {
    /// What the main chart of a page shows by default, of the device chosen there.
    pub fn of_chart<C: PageChart>(snapshot: &C::Snapshot, app: &AppConfig) -> Self {
        let (lines, end) = match C::lines(snapshot, app) {
            Some((history, end)) => {
                let line = |metric: &C::Metric| {
                    let samples = history.get(*metric)?.clone();
                    Some((samples, metric.color_slot()))
                };
                (C::BASE.iter().filter_map(line).collect(), end)
            }
            None => (Vec::new(), 0),
        };
        Self {
            style: C::config(app).0.style,
            lines,
            end,
            reading: C::summary(snapshot, app),
        }
    }
}

/// A page's line in the expanded sidebar. It is redrawn with each snapshot, so cache it.
pub struct PagePreview<S: Recordable> {
    page: Page,
    hub: Hub,
    snapshot: TopicSubscription<S>,
    summarize: fn(&S, &AppConfig) -> Summary,
    /// Says which device is shown.
    _config: Subscription,
    _time: Subscription,
}

impl<S: Recordable> PagePreview<S> {
    pub fn build(
        page: Page,
        summarize: fn(&S, &AppConfig) -> Summary,
        hub: &Hub,
        cx: &mut App,
    ) -> AnyView {
        let time = TimeMachine::global(cx);
        cx.new(|cx: &mut Context<Self>| Self {
            page,
            hub: hub.clone(),
            snapshot: hub.subscribe(cx),
            summarize,
            _config: cx.observe_global::<AppConfig>(|_, cx| cx.notify()),
            _time: cx.observe(&time, |_, _, cx| cx.notify()),
        })
        .into()
    }

    /// Only the machines shown go to the past. The others have nothing to say about that moment, and
    /// the present must not be next to it.
    fn is_out_of_time(&self, cx: &App) -> bool {
        let time = TimeMachine::global(cx).read(cx);
        time.moment().is_some() && !time.takes_along(&self.hub)
    }
}

impl<S: Recordable> Render for PagePreview<S> {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        super::testing::count_render("PagePreview");
        let snapshot = self.snapshot.latest(cx);
        let snapshot = snapshot.filter(|_| !self.is_out_of_time(cx));
        let summary = snapshot.map(|it| (self.summarize)(&it, cx.global::<AppConfig>()));
        // The last sample of a long chart is an average, and not the current value.
        let plain = self.snapshot.plain(cx).filter(|_| summary.is_some());
        let plain = plain.map(|it| (self.summarize)(&it, cx.global::<AppConfig>()));
        let reading = format::or_dash(plain.map(|it| it.reading));
        let style = summary.as_ref().map(|it| it.style).unwrap_or_default();
        let series = summary.map(|Summary { lines, end, .. }| {
            let is_alone = lines.len() == 1;
            let series = lines.into_iter().map(|(samples, color)| {
                if is_alone {
                    Series::small_area(samples, Theme::of(cx).primary)
                } else {
                    Series::small_line(samples, series_color(color, cx))
                }
            });
            (series.collect(), end)
        });
        RailPreview::new(self.page.label(), reading, series, CpuHistory::LEN)
            .style(ChartClass::Values.resolve(style))
    }
}

#[cfg(test)]
mod tests {
    use gpui::{TestAppContext, VisualTestContext, size};
    use monitor_core::{
        CpuSnapshot, DiskSnapshot, ExternalSourcesSnapshot, GpuSnapshot, MemorySnapshot,
        NetworkSnapshot, ProcessListSnapshot,
    };

    use super::*;
    use crate::{
        config::LOCAL_SERVER_ID,
        hub::Hub,
        views::testing::{click, fake_app, fake_gpus, fake_network, take_renders},
    };

    /// Lets the charts of a closing list go.
    fn finish_closing(cx: &mut VisualTestContext) {
        cx.executor().advance_clock(MachinePreviews::LEAVE_DURATION);
        cx.run_until_parked();
    }

    fn expand(cx: &mut TestAppContext) {
        cx.update(|cx| AppConfig::update(cx, |app| app.expanded_sidebar = true));
    }

    fn page_left(cx: &mut VisualTestContext, pane: &'static str) -> Pixels {
        cx.debug_bounds(pane).unwrap().left()
    }

    #[gpui::test]
    fn only_the_expanded_sidebar_measures_every_page(cx: &mut TestAppContext) {
        let (hub, _engine, _wakes) = cx.update(fake_app);
        cx.update(|cx| {
            AppConfig::update(cx, |app| app.layout.show_alone(Page::Failures));
        });
        expand(cx);
        let subscribers = || {
            [
                hub.subscriber_count::<CpuSnapshot>(),
                hub.subscriber_count::<MemorySnapshot>(),
                hub.subscriber_count::<GpuSnapshot>(),
                hub.subscriber_count::<DiskSnapshot>(),
                hub.subscriber_count::<NetworkSnapshot>(),
                hub.subscriber_count::<ExternalSourcesSnapshot>(),
                hub.subscriber_count::<ProcessListSnapshot>(),
            ]
        };
        let (_root, cx) = cx.add_window_view(RootView::new);
        cx.simulate_resize(size(px(960.), px(1000.)));
        cx.run_until_parked();
        assert_eq!(subscribers(), [1, 1, 1, 1, 1, 1, 0]);
        assert_eq!(page_left(cx, "pane-Failures"), NavRail::EXPANDED_WIDTH);

        click("toggle-sidebar", cx);
        assert!(!cx.update(|_, cx| cx.global::<AppConfig>().expanded_sidebar));
        assert_eq!(subscribers(), [0; 7]);
        assert_eq!(page_left(cx, "pane-Failures"), NavRail::WIDTH);

        click("toggle-sidebar", cx);
        assert_eq!(subscribers(), [1, 1, 1, 1, 1, 1, 0]);
        click("destination-Processes", cx);
        assert_eq!(page_left(cx, "pane-Processes"), NavRail::EXPANDED_WIDTH);
    }

    #[gpui::test]
    fn it_collapses_while_the_pages_need_the_room(cx: &mut TestAppContext) {
        let _app = cx.update(fake_app);
        expand(cx);
        let (_root, cx) = cx.add_window_view(RootView::new);
        cx.simulate_resize(size(px(800.), px(1000.)));
        cx.run_until_parked();
        assert_eq!(page_left(cx, "pane-CPU"), NavRail::EXPANDED_WIDTH);

        cx.update(|_, cx| {
            AppConfig::update(cx, |app| app.layout.show_beside(Page::Cpu, Page::Memory));
        });
        cx.run_until_parked();
        assert_eq!(page_left(cx, "pane-CPU"), NavRail::WIDTH);
        click("toggle-sidebar", cx);
        assert!(cx.update(|_, cx| cx.global::<AppConfig>().expanded_sidebar));

        cx.simulate_resize(size(px(960.), px(1000.)));
        cx.run_until_parked();
        assert_eq!(page_left(cx, "pane-CPU"), NavRail::EXPANDED_WIDTH);
        let memory = cx.debug_bounds("pane-Memory").unwrap();
        assert!(memory.size.width >= px(320.), "{memory:?}");
        assert!(memory.right() <= px(960.) - MARGIN, "{memory:?}");
    }

    #[gpui::test]
    fn a_snapshot_redraws_only_its_own_preview(cx: &mut TestAppContext) {
        let (hub, _engine, wakes) = cx.update(fake_app);
        cx.update(|cx| {
            AppConfig::update(cx, |app| app.layout.show_alone(Page::Failures));
        });
        expand(cx);
        let (_root, cx) = cx.add_window_view(RootView::new);
        cx.simulate_resize(size(px(960.), px(1000.)));
        // One of each preview, and that of the page.
        for _ in 0..7 {
            cx.update(|_, cx| hub.deliver_next(&wakes, cx));
        }
        cx.run_until_parked();
        take_renders();
        cx.update(|_, cx| {
            hub.set_live(false, cx);
            hub.show_one(fake_gpus(), cx);
        });
        cx.run_until_parked();
        assert_eq!(take_renders(), [("PagePreview", 1)].into());
    }

    #[gpui::test]
    fn clicking_the_selected_machine_collapses_and_reexpands_it(cx: &mut TestAppContext) {
        let (hub, _engine, _wakes) = cx.update(fake_app);
        cx.update(|cx| {
            AppConfig::update(cx, |app| app.layout.show_alone(Page::Failures));
        });
        // Its clicks would hit rows that are still moving.
        cx.update(|cx| AppConfig::update(cx, |app| app.appearance.reduced_motion = true));
        expand(cx);
        let subscribers = || {
            [
                hub.subscriber_count::<CpuSnapshot>(),
                hub.subscriber_count::<MemorySnapshot>(),
                hub.subscriber_count::<GpuSnapshot>(),
                hub.subscriber_count::<DiskSnapshot>(),
                hub.subscriber_count::<NetworkSnapshot>(),
                hub.subscriber_count::<ExternalSourcesSnapshot>(),
                hub.subscriber_count::<ProcessListSnapshot>(),
            ]
        };
        let (_root, cx) = cx.add_window_view(RootView::new);
        cx.simulate_resize(size(px(960.), px(1000.)));
        cx.run_until_parked();

        assert!(cx.debug_bounds("server-open-local").is_some());
        assert!(cx.debug_bounds("destination-CPU").is_some());
        assert_eq!(subscribers(), [1, 1, 1, 1, 1, 1, 0]);

        // Collapse active machine.
        click("server-local", cx);
        assert!(cx.debug_bounds("server-closed-local").is_some());
        assert!(cx.debug_bounds("server-open-local").is_none());
        assert!(cx.debug_bounds("destination-CPU").is_none());
        assert_eq!(
            cx.update(|_, cx| cx.global::<AppConfig>().servers.selected.clone()),
            LOCAL_SERVER_ID
        );
        assert!(cx.debug_bounds("pane-Failures").is_some());
        assert_eq!(subscribers(), [0; 7]);

        // Re-expand active machine.
        click("server-local", cx);
        assert!(cx.debug_bounds("server-open-local").is_some());
        assert!(cx.debug_bounds("destination-CPU").is_some());
        assert_eq!(subscribers(), [1, 1, 1, 1, 1, 1, 0]);

        // Collapse local, then switch to a remote server: it should open expanded.
        click("server-local", cx);
        assert!(cx.debug_bounds("destination-CPU").is_none());

        let remote_id = cx.update(|_, cx| {
            let mut id = String::new();
            AppConfig::update(cx, |app| {
                id = app.servers.add("Prod VPS".into(), "ops@127.0.0.1".into());
            });
            id
        });
        cx.run_until_parked();

        let remote_selector: &'static str = format!("server-{remote_id}").leak();
        let remote_down: &'static str = format!("server-open-{remote_id}").leak();
        let remote_right: &'static str = format!("server-closed-{remote_id}").leak();
        assert!(cx.debug_bounds(remote_down).is_some());
        assert!(cx.debug_bounds("destination-CPU").is_some());

        // Collapse the remote server by clicking it again.
        click(remote_selector, cx);
        assert!(cx.debug_bounds(remote_right).is_some());
        assert!(cx.debug_bounds(remote_down).is_none());
        assert!(cx.debug_bounds("destination-CPU").is_none());
        assert_eq!(
            cx.update(|_, cx| cx.global::<AppConfig>().servers.selected.clone()),
            remote_id
        );
    }

    #[gpui::test]
    fn the_charts_of_the_machine_left_stay_until_its_list_is_closed(cx: &mut TestAppContext) {
        let (local, _engine, _wakes) = cx.update(fake_app);
        cx.update(|cx| {
            AppConfig::update(cx, |app| app.layout.show_alone(Page::Failures));
        });
        expand(cx);
        let (_root, cx) = cx.add_window_view(RootView::new);
        cx.simulate_resize(size(px(960.), px(1000.)));
        cx.run_until_parked();
        let charts = |hub: &Hub| hub.subscriber_count::<GpuSnapshot>();
        click("server-local", cx);
        assert_eq!(charts(&local), 1, "it is still closing");
        finish_closing(cx);
        assert_eq!(charts(&local), 0);

        // Opened again before it is closed, it keeps those it has.
        for _ in 0..3 {
            click("server-local", cx);
            assert_eq!(charts(&local), 1);
        }
        finish_closing(cx);
        assert_eq!(charts(&local), 1);

        cx.update(|_, cx| {
            AppConfig::update(cx, |app| {
                app.servers.add("Prod VPS".into(), "ops@127.0.0.1".into());
            });
        });
        cx.run_until_parked();
        let remote = cx.update(|_, cx| cx.global::<Hub>().clone());
        assert_eq!((charts(&local), charts(&remote)), (1, 1));
        finish_closing(cx);
        assert_eq!((charts(&local), charts(&remote)), (0, 1));
    }

    #[gpui::test]
    fn the_charts_of_every_machine_stay_while_another_is_shown(cx: &mut TestAppContext) {
        let _app = cx.update(fake_app);
        cx.update(|cx| {
            AppConfig::update(cx, |app| {
                app.appearance.reduced_motion = true;
                app.servers.keep_connected = true;
                app.servers.add("Prod VPS".into(), "ops@127.0.0.1".into());
            });
        });
        expand(cx);
        let (_root, cx) = cx.add_window_view(RootView::new);
        // Both lists fit.
        cx.simulate_resize(size(px(960.), px(2000.)));
        cx.run_until_parked();
        let selected = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| cx.global::<AppConfig>().servers.selected.clone())
        };
        assert_eq!(selected(cx), "remote-1");
        assert!(cx.debug_bounds("destination-local-CPU").is_some());

        click("server-local", cx);
        assert_eq!(selected(cx), LOCAL_SERVER_ID);
        assert!(cx.debug_bounds("destination-CPU").is_some());
        assert!(cx.debug_bounds("destination-remote-1-CPU").is_some());

        // A page of another machine is one click away.
        click("destination-remote-1-Memory", cx);
        assert_eq!(selected(cx), "remote-1");
        assert!(cx.debug_bounds("pane-Memory").is_some());

        // Each list is closed on its own, and stays closed when another machine is shown.
        click("server-remote-1", cx);
        assert!(cx.debug_bounds("destination-CPU").is_none());
        assert!(cx.debug_bounds("destination-local-CPU").is_some());
        click("destination-local-CPU", cx);
        assert!(cx.debug_bounds("destination-remote-1-CPU").is_none());
        click("server-remote-1", cx);
        assert!(cx.debug_bounds("destination-CPU").is_some());

        // Icons are the same for every machine, so one list is enough.
        cx.update(|_, cx| AppConfig::update(cx, |app| app.expanded_sidebar = false));
        cx.run_until_parked();
        assert!(cx.debug_bounds("destination-CPU").is_some());
        assert!(cx.debug_bounds("destination-local-CPU").is_none());
    }

    #[gpui::test]
    fn in_the_past_the_other_machines_do_not_show_the_present(cx: &mut TestAppContext) {
        let (local, _engine, _wakes) = cx.update(fake_app);
        let build = |cx: &mut App| {
            cx.new(|cx: &mut Context<PagePreview<GpuSnapshot>>| PagePreview {
                page: Page::Gpu,
                hub: local.clone(),
                snapshot: local.subscribe(cx),
                summarize: Summary::of_chart::<crate::views::gpu::GpuChart>,
                _config: cx.observe_global::<AppConfig>(|_, _| ()),
                _time: cx.observe_global::<AppConfig>(|_, _| ()),
            })
        };
        let preview = cx.update(build);
        let is_out_of_time = |cx: &mut TestAppContext| {
            cx.run_until_parked();
            preview.read_with(cx, |preview, cx| preview.is_out_of_time(cx))
        };
        let go_back = |cx: &mut TestAppContext| {
            cx.update(|cx| {
                let now = monitor_core::Timestamp::now();
                TimeMachine::global(cx).update(cx, |machine, cx| machine.go_to(now, cx));
            });
        };
        assert!(!is_out_of_time(cx));
        go_back(cx);
        assert!(!is_out_of_time(cx), "it is the machine that went there");
        cx.update(|cx| {
            AppConfig::update(cx, |app| {
                app.servers.add("Prod VPS".into(), "ops@127.0.0.1".into());
            });
        });
        assert!(!is_out_of_time(cx));
        go_back(cx);
        assert!(is_out_of_time(cx));
    }

    #[gpui::test]
    fn pages_are_set_in_from_the_machine_they_are_of(cx: &mut TestAppContext) {
        let _app = cx.update(fake_app);
        expand(cx);
        let (_root, cx) = cx.add_window_view(RootView::new);
        cx.simulate_resize(size(px(960.), px(1000.)));
        cx.run_until_parked();
        let machine = cx.debug_bounds("server-local").unwrap();
        let page = cx.debug_bounds("destination-CPU").unwrap();
        assert!(page.left() >= machine.left() + px(16.), "{page:?}");
        assert!(page.right() <= machine.right(), "{page:?}");
        assert!(page.top() >= machine.bottom(), "{page:?}");
    }

    #[test]
    fn a_summary_is_about_the_device_chosen_and_not_the_metrics() {
        use crate::views::{gpu::GpuChart, network::NetworkChart};

        let mut app = AppConfig::default();
        app.gpu.metrics = crate::selection::Selection::only(monitor_core::GpuMetric::Copy);
        let first = Summary::of_chart::<GpuChart>(&fake_gpus(), &app);
        assert_eq!(first.reading, "40%");
        assert_eq!(first.lines.len(), 1);
        assert_eq!(*first.lines[0].0, [Some(10.), Some(40.)]);

        // It reports nothing, which is not zero.
        app.gpu.selected = 1;
        let second = Summary::of_chart::<GpuChart>(&fake_gpus(), &app);
        assert_eq!(second.reading, "–");
        assert!(second.lines.is_empty());

        let network = Summary::of_chart::<NetworkChart>(&fake_network(), &app);
        assert_eq!(network.reading, "4.0 MiB/s");
        assert_eq!(network.lines.len(), 2);
    }
}
