use gpui::{
    App, Context, Div, IntoElement, Pixels, Render, SharedString, Size, Window, div, prelude::*, px,
};
use monitor_core::{CollectorFailures, Failure, FailureCause, LoadFailureSnapshot};
use monitor_design::{
    Connected, Emblem, EmblemState, SEAM, ShapeName, Theme, TypeScaleExt, type_scale,
};

use super::page::{Heading, adaptive, toggle, toggles};
use crate::{
    config::AppConfig,
    hub::{Hub, TopicSubscription},
    layout::Page,
};

/// Lists what the collectors were unable to load, and why.
pub struct FailuresPage {
    failures: TopicSubscription<LoadFailureSnapshot>,
}

impl FailuresPage {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            failures: cx.global::<Hub>().clone().subscribe(cx),
        }
    }

    fn content(&mut self, size: Size<Pixels>, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let sources = cx.global::<AppConfig>().failures.sources;
        let snapshot = self.failures.latest(cx);
        let collectors = snapshot
            .as_ref()
            .map_or(&[][..], |snapshot| &snapshot.collectors);
        div()
            .id("failures")
            .size_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                Heading {
                    page: Page::Failures,
                    state: state(snapshot.as_deref()),
                    details: vec![summary(snapshot.as_deref())],
                    value: None,
                }
                .element(size.width, cx),
            )
            .child(toggles([toggle("Sources", sources, |app, on| {
                app.failures.sources = on;
            })]))
            .child(div().flex().flex_none().flex_col().gap(SEAM).children(
                collectors.iter().enumerate().map(|(index, collector)| {
                    card(collector, index, collectors.len(), sources, cx)
                }),
            ))
    }
}

impl Render for FailuresPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        adaptive(cx, Self::content)
    }
}

fn state(snapshot: Option<&LoadFailureSnapshot>) -> EmblemState {
    let known = snapshot.map(|snapshot| &snapshot.collectors);
    match known.filter(|collectors| !collectors.is_empty()) {
        None => EmblemState::Unknown,
        Some(all) if all.iter().all(|it| it.failures.is_empty()) => EmblemState::Calm,
        Some(_) => EmblemState::Raised,
    }
}

fn summary(snapshot: Option<&LoadFailureSnapshot>) -> SharedString {
    let Some(snapshot) = snapshot.filter(|snapshot| !snapshot.collectors.is_empty()) else {
        return "No data".into();
    };
    let collectors = snapshot.collectors.iter();
    match collectors.map(|collector| collector.failures.len()).sum() {
        0 => "Everything could be loaded".into(),
        1 => "1 thing could not be loaded".into(),
        count => format!("{count} things could not be loaded").into(),
    }
}

/// One of `count` cards that make up one piece.
fn card(collector: &CollectorFailures, index: usize, count: usize, sources: bool, cx: &App) -> Div {
    let scheme = Theme::of(cx);
    let name = collector_label(&collector.collector);
    let page = collector_page(&collector.collector);
    let is_fine = collector.failures.is_empty();
    let state = if is_fine {
        EmblemState::Calm
    } else {
        EmblemState::Raised
    };
    let emblem = Emblem::new(
        SharedString::from(collector.collector.to_string()),
        page.map_or("box", Page::icon),
        page.map_or(ShapeName::Circle, Page::shape),
    )
    .measured(state)
    .size(px(36.));
    div()
        .debug_selector(|| format!("failures-{name}"))
        .flex()
        .flex_none()
        .gap_4()
        .px_4()
        .py_3()
        .bg(scheme.surface_container_high)
        .connected(index, count, 1)
        .child(emblem)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .justify_center()
                .gap_2()
                .child(
                    div()
                        .child(
                            div()
                                .type_style(type_scale::TITLE_SMALL)
                                .text_color(scheme.on_surface)
                                .child(name),
                        )
                        .when(is_fine, |texts| {
                            texts.child(quiet("Everything could be loaded".into(), cx))
                        }),
                )
                .children(
                    collector
                        .failures
                        .iter()
                        .map(|failure| row(failure, sources, cx)),
                ),
        )
}

fn quiet(text: SharedString, cx: &App) -> Div {
    div()
        .type_style(type_scale::BODY_SMALL)
        .text_color(Theme::of(cx).on_surface_variant)
        .child(text)
}

/// The texts wrap, since a path cut short would be of no use.
fn row(failure: &Failure, sources: bool, cx: &App) -> Div {
    div()
        .w_full()
        .child(
            div()
                .type_style(type_scale::BODY_MEDIUM)
                .text_color(Theme::of(cx).primary)
                .child(failure.what.to_string()),
        )
        .child(quiet(cause_label(&failure.cause), cx))
        .when(sources, |row| {
            row.child(quiet(failure.source.to_string().into(), cx))
        })
}

/// The page that shows what a collector loads. It may be a collector of another version of the app,
/// from a recording.
fn collector_page(name: &str) -> Option<Page> {
    match name {
        "system" => Some(Page::System),
        "cpu" => Some(Page::Cpu),
        "memory" => Some(Page::Memory),
        "gpu" => Some(Page::Gpu),
        "disk" | "ssd" => Some(Page::Disks),
        "network" | "traffic-history" => Some(Page::Network),
        "apps" => Some(Page::Apps),
        "processes" => Some(Page::Processes),
        "docker" => Some(Page::Docker),
        _ => None,
    }
}

/// The same name as its page.
fn collector_label(name: &str) -> SharedString {
    match collector_page(name) {
        // They share the page of the disks.
        Some(_) if name == "ssd" => "SSDs".into(),
        // It shares the page of the network.
        Some(_) if name == "traffic-history" => "Traffic history".into(),
        Some(page) => page.label().into(),
        None => name.to_owned().into(),
    }
}

fn cause_label(cause: &FailureCause) -> SharedString {
    match cause {
        FailureCause::Missing => "This computer does not report it".into(),
        FailureCause::Denied => "No permission to read it".into(),
        FailureCause::Malformed => "It was not in the expected format".into(),
        FailureCause::Unsupported => "This app does not support it yet".into(),
        FailureCause::Other(message) => message.clone().into(),
    }
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;
    use monitor_core::{
        CpuSnapshot, DiskSnapshot, DockerSnapshot, GpuSnapshot, MemorySnapshot, NetworkSnapshot,
        ProcessListSnapshot, Recordable, SsdSnapshot, SystemSnapshot, TrafficHistorySnapshot,
    };

    use super::*;
    use crate::views::{
        RootView,
        testing::{click, fake_app},
    };

    #[test]
    fn collectors_are_called_like_their_pages() {
        assert_eq!(collector_label(CpuSnapshot::NAME), "CPU");
        assert_eq!(collector_label(MemorySnapshot::NAME), "Memory");
        assert_eq!(collector_label(GpuSnapshot::NAME), "GPU");
        assert_eq!(collector_label(DiskSnapshot::NAME), "Disks");
        assert_eq!(collector_label(SsdSnapshot::NAME), "SSDs");
        assert_eq!(collector_label(ProcessListSnapshot::NAME), "Processes");
        assert_eq!(collector_label(SystemSnapshot::NAME), "System");
        assert_eq!(collector_label(NetworkSnapshot::NAME), "Network");
        assert_eq!(
            collector_label(TrafficHistorySnapshot::NAME),
            "Traffic history"
        );
        assert_eq!(collector_label(DockerSnapshot::NAME), "Docker");
        assert_eq!(collector_label("fans"), "fans");
    }

    #[test]
    fn no_data_is_not_the_same_as_no_failures() {
        assert_eq!(summary(None), "No data");
        assert_eq!(state(None), EmblemState::Unknown);
        let mut snapshot = LoadFailureSnapshot::default();
        assert_eq!(summary(Some(&snapshot)), "No data");
        snapshot.collectors.push(CollectorFailures {
            collector: "cpu".into(),
            failures: Vec::new(),
        });
        assert_eq!(summary(Some(&snapshot)), "Everything could be loaded");
        assert_eq!(state(Some(&snapshot)), EmblemState::Calm);
    }

    #[gpui::test]
    fn lists_the_failures_of_each_collector(cx: &mut TestAppContext) {
        let (hub, _engine, wakes) = cx.update(fake_app);
        cx.update(|cx| AppConfig::update(cx, |app| app.layout.show_alone(Page::Failures)));
        let (_root, cx) = cx.add_window_view(RootView::new);
        cx.run_until_parked();
        assert!(cx.debug_bounds("failures-Memory").is_none());

        cx.update(|_, cx| hub.deliver_next(&wakes, cx));
        cx.run_until_parked();
        assert!(cx.debug_bounds("failures-CPU").is_some());
        let height = |cx: &mut gpui::VisualTestContext| {
            cx.debug_bounds("failures-Memory").unwrap().size.height
        };
        let with_sources = height(cx);
        click("toggle-Sources", cx);
        assert!(height(cx) < with_sources);
    }
}
