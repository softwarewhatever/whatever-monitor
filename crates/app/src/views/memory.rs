use gpui::{
    App, Context, Div, Entity, Hsla, IntoElement, Pixels, Render, SharedString, Size,
    StyleRefinement, Subscription, Window, div, prelude::*, px,
};
use monitor_core::{Lines, MemoryBreakdown, MemoryMetric, MemorySnapshot, MemoryTimings};
use monitor_design::{
    ChartStyle, EmblemState, MetricBar, Segment, SegmentedButtons, StackedBar, Theme, TypeScaleExt,
    type_scale,
};

use super::{
    chart::{MetricChart, PageChart, Plotted},
    hardware_detail,
    memory_apps::MemoryApps,
    page::{Heading, adaptive, detail_tiles, reading, toggle, toggles},
    power::{POWER, Power, PowerChart, PowerSource},
};
use crate::{
    config::{AppConfig, ChartConfig, MemoryConfig, MemoryTab},
    format,
    hub::{ChartClock, Hub, TopicSubscription},
    layout::Page,
    selection::Selection,
};

/// Has a tab about the memory as a whole, one about what uses it, and one with per-slot hardware
/// details.
///
/// The first lays out the chart, the bars, the breakdown and the details. The chart and the bars
/// animate on their own schedules, so each is a cached view.
pub struct MemoryPage {
    config: MemoryConfig,
    memory: TopicSubscription<MemorySnapshot>,
    chart: Entity<MetricChart<MemoryChart>>,
    power: Entity<PowerChart<MemoryPower>>,
    bars: Entity<MemoryBars>,
    /// Only while its tab is open.
    apps: Option<Entity<MemoryApps>>,
    _config: Subscription,
}

impl MemoryTab {
    const ALL: [Self; 3] = [Self::Overview, Self::Apps, Self::Hardware];

    fn label(self) -> &'static str {
        match self {
            Self::Overview => "Overview",
            Self::Apps => "By app",
            Self::Hardware => "Hardware",
        }
    }
}

const MIN_DETAIL_WIDTH: Pixels = px(136.);

impl MemoryPage {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let config = cx.global::<AppConfig>().memory.clone();
        Self {
            config,
            memory: cx.global::<Hub>().clone().subscribe(cx),
            chart: cx.new(MetricChart::new),
            power: cx.new(PowerChart::new),
            bars: cx.new(MemoryBars::new),
            apps: None,
            _config: cx.observe_global::<AppConfig>(|this, cx| {
                let config = cx.global::<AppConfig>().memory.clone();
                if this.config != config {
                    this.config = config;
                    cx.notify();
                }
            }),
        }
    }

    fn content(&mut self, size: Size<Pixels>, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let tab = self.config.tab;
        let snapshot = self.memory.latest(cx);
        let used = snapshot.as_ref().and_then(|memory| memory.used_percent());
        let summary = snapshot.iter().flat_map(|memory| {
            let usage = format!(
                "{} available · {} cached",
                format::bytes(memory.available),
                format::bytes(memory.cached)
            );
            [format::memory_info(&memory.info), Some(usage.into())]
                .into_iter()
                .flatten()
        });
        let page = div()
            .size_full()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                Heading {
                    page: Page::Memory,
                    state: EmblemState::of_load(used),
                    details: summary.collect(),
                    value: Some(
                        reading(cx)
                            .child(format::percent(used, 0))
                            .into_any_element(),
                    ),
                }
                .element(size.width, cx),
            )
            .child(Self::tabs(tab));
        match tab {
            MemoryTab::Overview => {
                self.apps = None;
                self.overview(page, snapshot.as_deref(), size.width, cx)
                    .into_any_element()
            }
            MemoryTab::Apps => {
                let apps = self.apps.get_or_insert_with(|| cx.new(MemoryApps::new));
                page.child(div().flex_1().min_h_0().child(apps.clone()))
                    .into_any_element()
            }
            MemoryTab::Hardware => {
                self.apps = None;
                page.id("memory")
                    .overflow_y_scroll()
                    .child(hardware_detail::memory_hardware(
                        snapshot.as_deref(),
                        size.width,
                        cx,
                    ))
                    .into_any_element()
            }
        }
    }

    fn tabs(tab: MemoryTab) -> Div {
        let selected = MemoryTab::ALL.iter().position(|other| *other == tab);
        div().flex_none().flex().child(
            div().debug_selector(|| "memory-tabs".into()).child(
                SegmentedButtons::new(
                    "memory-tabs",
                    MemoryTab::ALL.map(|tab| Segment::label(tab.label())),
                    selected.unwrap_or_default(),
                )
                .on_change(|index, _, cx| {
                    AppConfig::update(cx, |app| app.memory.tab = MemoryTab::ALL[index]);
                }),
            ),
        )
    }

    /// Adds the parts of the first tab to the `page`.
    fn overview(
        &self,
        page: Div,
        snapshot: Option<&MemorySnapshot>,
        width: Pixels,
        cx: &gpui::App,
    ) -> impl IntoElement + use<> {
        let config = &self.config;
        let has_power =
            snapshot.is_some_and(|memory| memory.power_watts.is_some() || memory.power.is_known());
        let chart_height = MetricChart::<MemoryChart>::min_height(cx.global::<AppConfig>(), width);
        let style = || StyleRefinement::default().w_full();
        page.id("memory")
            .overflow_y_scroll()
            .child(Self::toggles(config, has_power))
            .when(config.chart.shown, |page| {
                page.child(
                    self.chart
                        .clone()
                        .cached(style().flex_1().min_h(chart_height)),
                )
            })
            .when(config.power && has_power, |page| {
                page.child(PowerChart::element(&self.power, !config.chart.shown))
            })
            .child(
                self.bars
                    .clone()
                    .cached(style().flex_none().h(MemoryBars::HEIGHT)),
            )
            .children(snapshot.and_then(|memory| Self::breakdown(memory, width, cx)))
            .when(config.advanced, |page| {
                page.child(Self::details(snapshot, width, cx))
            })
    }

    fn toggles(config: &MemoryConfig, has_power: bool) -> impl IntoElement + use<> {
        let chart = config.chart;
        toggles(
            [toggle("Chart", chart.shown, |app, on| {
                app.memory.chart.shown = on;
            })]
            .into_iter()
            // These only change the charts.
            .chain(
                [
                    toggle("Grid", chart.grid, |app, on| app.memory.chart.grid = on),
                    toggle("Dots", chart.dots, |app, on| app.memory.chart.dots = on),
                ]
                .into_iter()
                .filter(|_| chart.shown || (has_power && config.power)),
            )
            .chain(has_power.then(|| toggle(POWER, config.power, |app, on| app.memory.power = on)))
            .chain([toggle("Advanced", config.advanced, |app, on| {
                app.memory.advanced = on;
            })]),
        )
    }

    /// What the memory is used for. `None` if that was not measured.
    fn breakdown(memory: &MemorySnapshot, width: Pixels, cx: &gpui::App) -> Option<Div> {
        let parts = parts(&memory.breakdown()?, cx);
        Some(
            composition(parts, memory.total, width, cx)
                .debug_selector(|| "memory-breakdown".into()),
        )
    }

    fn details(memory: Option<&MemorySnapshot>, width: Pixels, cx: &gpui::App) -> Div {
        let muted = Theme::of(cx).on_surface_variant;
        let area = div().debug_selector(|| "memory-details".into()).flex_none();
        let Some(memory) = memory else {
            return area
                .type_style(type_scale::BODY_MEDIUM)
                .text_color(muted)
                .child("No details");
        };
        area.child(detail_tiles(rows(memory), width, MIN_DETAIL_WIDTH, cx))
    }
}

/// A bar divided into the `parts` of the `total`, and a tile that tells how large each one is.
pub fn composition(
    parts: Vec<(&'static str, u64, Hsla)>,
    total: u64,
    width: Pixels,
    cx: &gpui::App,
) -> Div {
    let bar = parts
        .iter()
        .map(|(_, bytes, color)| (format::fraction(*bytes, total), *color));
    let tiles = parts
        .iter()
        .map(|(label, bytes, color)| {
            let label = div()
                .flex()
                .items_center()
                .gap_2()
                .child(div().flex_none().size_2().rounded_full().bg(*color))
                .child(*label);
            (label, format::bytes(*bytes))
        })
        .collect();
    div()
        .flex_none()
        .flex()
        .flex_col()
        .gap_3()
        .child(StackedBar::new(bar))
        .child(detail_tiles(tiles, width, MIN_DETAIL_WIDTH, cx))
}

/// The parts of the breakdown that are known, with the colors that tell them apart.
fn parts(breakdown: &MemoryBreakdown, cx: &gpui::App) -> Vec<(&'static str, u64, Hsla)> {
    let scheme = Theme::of(cx);
    [
        Some(("Apps", breakdown.apps, scheme.primary)),
        breakdown
            .compressed
            .map(|bytes| ("Compressed", bytes, scheme.tertiary)),
        Some(("Kernel", breakdown.kernel, scheme.secondary)),
        Some(("Drivers and other", breakdown.other, scheme.outline)),
        Some(("Cache", breakdown.cache, scheme.primary_container)),
        Some(("Free", breakdown.free, scheme.surface_container_highest)),
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// What this machine never reports is left out, except for readings that come and go: those show a
/// dash, so that the others stay in place.
fn rows(memory: &MemorySnapshot) -> Vec<(&'static str, SharedString)> {
    let rate = |value: Option<u64>| match value {
        Some(bytes) => format!("{}/s", format::bytes(bytes)).into(),
        None => "–".into(),
    };
    let rates = memory.rates;
    let mut rows = vec![
        (
            "Waiting for memory",
            format::percent(memory.pressure.map(|pressure| pressure.some), 1),
        ),
        (
            "Hard faults",
            match rates {
                Some(rates) => format!("{}/s", rates.hard_faults).into(),
                None => "–".into(),
            },
        ),
        ("Swapped in", rate(rates.map(|rates| rates.swapped_in))),
        ("Swapped out", rate(rates.map(|rates| rates.swapped_out))),
    ];
    if let Some(compressed) = memory.compressed {
        let sizes = format!(
            "{} in {}",
            format::bytes(compressed.original),
            format::bytes(compressed.stored)
        );
        rows.push(("Compressed swap", sizes.into()));
    }
    if let Some(details) = memory.details {
        rows.extend(
            [
                ("Committed", details.committed),
                ("Commit limit", details.commit_limit),
                ("Buffers", details.buffers),
                ("Active", details.active),
                ("Inactive", details.inactive),
                ("Anonymous", details.anonymous),
                ("Mapped files", details.mapped),
                ("Shared", details.shared),
                ("Waiting for disk", details.dirty),
                ("Kernel caches", details.slab_reclaimable),
                ("Kernel objects", details.slab_unreclaimable),
                ("Page tables", details.page_tables),
                ("Kernel stacks", details.kernel_stacks),
            ]
            .map(|(label, bytes)| (label, format::bytes(bytes))),
        );
    }
    let info = &memory.info;
    if let Some(size) = format::common(info, |module| Some(module.size)) {
        let modules = format!("{} × {}", info.modules.len(), format::module_size(size));
        rows.push(("Modules", modules.into()));
    }
    if let Some(part) = format::common(info, |module| module.part.clone()) {
        rows.push(("Part number", part.into()));
    }
    if let Some(timings) = format::common(info, |module| module.timings) {
        let MemoryTimings {
            cas,
            row_to_column,
            precharge,
            active,
        } = timings;
        rows.push((
            "Rated timings",
            format!("{cas}-{row_to_column}-{precharge}-{active}").into(),
        ));
    }
    if let Some(reserved) = memory.reserved() {
        rows.push(("Hardware reserved", format::bytes(reserved)));
    }
    rows
}

impl Render for MemoryPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        adaptive(cx, Self::content)
    }
}

/// How much power all modules use.
pub struct MemoryPower(TopicSubscription<MemorySnapshot>);

impl PowerSource for MemoryPower {
    const NAME: &'static str = "MemoryPower";

    fn new(cx: &mut Context<PowerChart<Self>>) -> Self {
        Self(cx.global::<Hub>().clone().subscribe(cx))
    }

    fn config(app: &AppConfig) -> ChartConfig {
        ChartConfig {
            style: app.memory.power_style,
            ..app.memory.chart
        }
    }

    fn style(app: &mut AppConfig) -> &mut ChartStyle {
        &mut app.memory.power_style
    }

    fn clock(&self, cx: &App) -> ChartClock {
        self.0.clock(cx)
    }

    fn power(&self, cx: &App) -> Option<Power> {
        let memory = self.0.latest(cx)?;
        Some(Power {
            samples: memory.power.clone(),
            current: memory.power_watts,
            label: POWER,
        })
    }
}

impl Plotted for MemoryMetric {
    fn label(self) -> &'static str {
        match self {
            Self::Ram => "RAM",
            Self::Swap => "Swap",
            Self::Apps => "Apps",
            Self::Cache => "Cache",
            Self::Kernel => "Kernel",
            Self::Waiting => "Waiting for memory",
        }
    }

    fn color_slot(self) -> usize {
        match self {
            Self::Ram => 0,
            Self::Swap => 1,
            Self::Apps => 2,
            Self::Cache => 3,
            Self::Kernel => 4,
            Self::Waiting => 5,
        }
    }
}

pub struct MemoryChart;

impl PageChart for MemoryChart {
    const NAME: &'static str = "MemoryChart";
    type Snapshot = MemorySnapshot;
    type Metric = MemoryMetric;
    const BASE: &'static [MemoryMetric] = &[MemoryMetric::Ram];

    fn config(app: &AppConfig) -> (ChartConfig, Selection<MemoryMetric>) {
        (app.memory.chart, app.memory.metrics)
    }

    fn selection(app: &mut AppConfig) -> &mut Selection<MemoryMetric> {
        &mut app.memory.metrics
    }

    fn style(app: &mut AppConfig) -> &mut ChartStyle {
        &mut app.memory.chart.style
    }

    fn lines<'a>(
        memory: &'a MemorySnapshot,
        _: &AppConfig,
    ) -> Option<(&'a Lines<MemoryMetric>, u64)> {
        Some((&memory.history, memory.history_end))
    }
}

/// RAM and swap.
struct MemoryBars {
    memory: TopicSubscription<MemorySnapshot>,
}

impl MemoryBars {
    const GAP: Pixels = px(12.);
    /// A cached view is not measured, so its parent must know.
    const HEIGHT: Pixels = px(72.);

    fn new(cx: &mut Context<Self>) -> Self {
        Self {
            memory: cx.global::<Hub>().clone().subscribe(cx),
        }
    }
}

impl Render for MemoryBars {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        super::testing::count_render("MemoryBars");
        let bar = |id: &'static str, label: &'static str, part: u64, whole: u64| {
            MetricBar::new(
                id,
                label,
                format!("{} of {}", format::bytes(part), format::bytes(whole)),
                format::fraction(part, whole),
            )
        };
        let bars = self.memory.latest(cx).map(|memory| {
            [
                bar("ram", "RAM", memory.used(), memory.total),
                bar("swap", "Swap", memory.swap_used(), memory.swap_total),
            ]
        });
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap(Self::GAP)
            .children(bars.into_iter().flatten())
    }
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;

    use super::*;
    use crate::views::{
        RootView,
        testing::{click, fake_app},
    };

    #[test]
    fn the_bars_fit_the_height_of_their_view() {
        assert_eq!(MetricBar::HEIGHT * 2. + MemoryBars::GAP, MemoryBars::HEIGHT);
    }

    #[test]
    fn unmeasured_readings_are_not_shown_as_zero() {
        let rows = rows(&MemorySnapshot::default());
        let labels: Vec<_> = rows.iter().map(|(label, _)| *label).collect();
        assert_eq!(
            labels,
            [
                "Waiting for memory",
                "Hard faults",
                "Swapped in",
                "Swapped out"
            ]
        );
        assert!(rows.iter().all(|(_, value)| value == "–"));
    }

    #[gpui::test]
    fn the_details_are_shown_on_request(cx: &mut TestAppContext) {
        let (hub, _engine, wakes) = cx.update(fake_app);
        cx.update(|cx| AppConfig::update(cx, |app| app.layout.show_alone(Page::Memory)));
        let (_root, cx) = cx.add_window_view(RootView::new);
        cx.run_until_parked();
        assert!(cx.debug_bounds("memory-breakdown").is_none());
        cx.update(|_, cx| hub.deliver_next(&wakes, cx));
        cx.run_until_parked();
        assert!(cx.debug_bounds("memory-breakdown").is_some());
        assert!(cx.debug_bounds("memory-details").is_none());
        click("toggle-Advanced", cx);
        assert!(cx.debug_bounds("memory-breakdown").is_some());
        assert!(cx.debug_bounds("memory-details").is_some());
        assert!(cx.update(|_, cx| cx.global::<AppConfig>().memory.advanced));
    }

    #[gpui::test]
    fn the_hardware_tab_shows_slots(cx: &mut TestAppContext) {
        let (hub, _engine, wakes) = cx.update(fake_app);
        cx.update(|cx| AppConfig::update(cx, |app| app.layout.show_alone(Page::Memory)));
        let (_root, cx) = cx.add_window_view(RootView::new);
        cx.update(|_, cx| hub.deliver_next(&wakes, cx));
        cx.run_until_parked();
        assert!(cx.debug_bounds("memory-hardware").is_none());
        cx.update(|_, cx| AppConfig::update(cx, |app| app.memory.tab = MemoryTab::Hardware));
        cx.run_until_parked();
        assert!(cx.debug_bounds("memory-hardware").is_some());
        assert!(cx.debug_bounds("memory-slot-0").is_some());
        assert!(cx.debug_bounds("memory-slot-1").is_some());
    }
}
