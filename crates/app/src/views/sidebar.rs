//! The navigation rail, and what it shows of each page while it is expanded.

use std::sync::Arc;

use gpui::{
    AnyView, App, Context, IntoElement, Pixels, Render, SharedString, StyleRefinement,
    Subscription, Window, div, prelude::*, px,
};
use monitor_core::{CpuHistory, Recordable};
use monitor_design::{
    Destination, IconButton, NavRail, RailPreview, Series, Theme, WindowFrame, series_color,
};

use super::{
    chart::{PageChart, Plotted},
    workspace::Workspace,
};
use crate::{
    config::AppConfig,
    format,
    hub::{Hub, TopicSubscription},
    layout::Page,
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

/// The previews of the pages. They exist only while they are shown, so collapsing the sidebar ends
/// their subscriptions.
#[derive(Default)]
pub struct Sidebar {
    previews: Option<[Option<AnyView>; Page::ALL.len()]>,
}

impl Sidebar {
    /// The rail with all pages. The caller adds what else it does.
    pub fn rail(&mut self, window: &Window, cx: &mut App) -> NavRail {
        let expanded = is_expanded(window, cx);
        if !expanded {
            self.previews = None;
        } else if self.previews.is_none() {
            self.previews = Some(Page::ALL.map(|page| page.preview(cx)));
        }
        let previews = self.previews.clone().unwrap_or_default();
        let layout = cx.global::<AppConfig>().layout;
        let destinations = Page::ALL
            .into_iter()
            .zip(previews)
            .map(|(page, preview)| Destination {
                label: if expanded {
                    page.label()
                } else {
                    page.rail_label()
                },
                icon: page.icon(),
                selected: layout.shows(page),
                preview: preview.map(|preview| {
                    let style = StyleRefinement::default().size_full();
                    preview.cached(style).into_any_element()
                }),
            });
        NavRail::new(destinations, |index, _, cx| {
            AppConfig::update(cx, |app| app.layout.show_alone(Page::ALL[index]));
        })
        .expanded(expanded)
        .header(toggle(expanded, has_room(window, cx)))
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
            lines,
            end,
            reading: C::summary(snapshot, app),
        }
    }
}

/// A page's line in the expanded sidebar. It is redrawn with each snapshot, so cache it.
pub struct PagePreview<S: Recordable> {
    page: Page,
    snapshot: TopicSubscription<S>,
    summarize: fn(&S, &AppConfig) -> Summary,
    /// Says which device is shown.
    _config: Subscription,
}

impl<S: Recordable> PagePreview<S> {
    pub fn build(page: Page, summarize: fn(&S, &AppConfig) -> Summary, cx: &mut App) -> AnyView {
        cx.new(|cx: &mut Context<Self>| Self {
            page,
            snapshot: cx.global::<Hub>().clone().subscribe(cx),
            summarize,
            _config: cx.observe_global::<AppConfig>(|_, cx| cx.notify()),
        })
        .into()
    }
}

impl<S: Recordable> Render for PagePreview<S> {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        super::testing::count_render("PagePreview");
        let snapshot = self.snapshot.latest(cx);
        let summary = snapshot.map(|it| (self.summarize)(&it, cx.global::<AppConfig>()));
        let reading = format::or_dash(summary.as_ref().map(|it| it.reading.clone()));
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
    }
}

#[cfg(test)]
mod tests {
    use gpui::{TestAppContext, VisualTestContext, size};
    use monitor_core::{
        CpuSnapshot, DiskSnapshot, GpuSnapshot, MemorySnapshot, NetworkSnapshot,
        ProcessListSnapshot,
    };

    use super::*;
    use crate::views::{
        RootView,
        testing::{click, fake_app, fake_gpus, fake_network, take_renders},
    };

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
                hub.subscriber_count::<ProcessListSnapshot>(),
            ]
        };
        let (_root, cx) = cx.add_window_view(RootView::new);
        cx.simulate_resize(size(px(960.), px(1000.)));
        cx.run_until_parked();
        assert_eq!(subscribers(), [1, 1, 1, 1, 1, 0]);
        assert_eq!(page_left(cx, "pane-Failures"), NavRail::EXPANDED_WIDTH);

        click("toggle-sidebar", cx);
        assert!(!cx.update(|_, cx| cx.global::<AppConfig>().expanded_sidebar));
        assert_eq!(subscribers(), [0; 6]);
        assert_eq!(page_left(cx, "pane-Failures"), NavRail::WIDTH);

        click("toggle-sidebar", cx);
        assert_eq!(subscribers(), [1, 1, 1, 1, 1, 0]);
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
        for _ in 0..6 {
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
