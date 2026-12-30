use gpui::{
    App, Context, Div, Entity, IntoElement, Pixels, Render, SharedString, Size, StyleRefinement,
    Subscription, Window, div, prelude::*, px,
};
use monitor_core::{
    Gpu, GpuEngines, GpuMetric, GpuReadings, GpuSnapshot, Lines, SensorSamples, VideoUsage,
};
use monitor_design::{ChartStyle, Chip, EmblemState, MetricBar};

use super::{
    chart::{Beside, MetricChart, PageChart, Plotted},
    hardware_detail,
    page::{Heading, adaptive, detail_tiles, reading, toggle, toggles},
    power::{POWER, Power, PowerChart, PowerSource},
    temperature::{TemperatureChart, TemperatureSource},
};
use crate::{
    config::{AppConfig, ChartConfig, GpuConfig, GpuTab, Sensor},
    format,
    hub::{ChartClock, Hub, TopicSubscription},
    layout::Page,
    selection::Selection,
};

impl GpuTab {
    const ALL: [Self; 2] = [Self::Overview, Self::Hardware];

    fn label(self) -> &'static str {
        match self {
            Self::Overview => "Overview",
            Self::Hardware => "Hardware",
        }
    }
}

/// Shows one graphics card, chosen in the config. The chart and the bars animate on their own
/// schedules, so each is a cached view.
pub struct GpuPage {
    config: GpuConfig,
    gpus: TopicSubscription<GpuSnapshot>,
    chart: Entity<MetricChart<GpuChart>>,
    temperature: Entity<TemperatureChart<GpuTemperature>>,
    power: Entity<PowerChart<GpuPower>>,
    bars: Entity<GpuBars>,
    _config: Subscription,
}

/// The first one, if the one chosen is not there. It may have been removed since, or not be there
/// yet at a past moment.
fn chosen(snapshot: &GpuSnapshot, config: GpuConfig) -> Option<(usize, &Gpu)> {
    let index = Some(config.selected).filter(|index| *index < snapshot.gpus.len());
    let index = index.unwrap_or(0);
    Some((index, snapshot.gpus.get(index)?))
}

impl GpuPage {
    /// Fits "3.0 ×16 (4.0 ×16)".
    const MIN_DETAIL_WIDTH: Pixels = px(170.);

    pub fn new(cx: &mut Context<Self>) -> Self {
        let config = cx.global::<AppConfig>().gpu;
        Self {
            config,
            gpus: cx.global::<Hub>().clone().subscribe(cx),
            chart: cx.new(MetricChart::new),
            temperature: cx.new(TemperatureChart::new),
            power: cx.new(PowerChart::new),
            bars: cx.new(|cx| GpuBars::new(config, cx)),
            _config: cx.observe_global::<AppConfig>(|this, cx| {
                let config = cx.global::<AppConfig>().gpu;
                if this.config != config {
                    this.config = config;
                    this.bars.update(cx, |bars, cx| {
                        bars.config = config;
                        cx.notify();
                    });
                    cx.notify();
                }
            }),
        }
    }

    fn content(&mut self, size: Size<Pixels>, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let config = self.config;
        let snapshot = self.gpus.latest(cx);
        let shown = snapshot.as_ref().and_then(|gpus| chosen(gpus, config));
        let gpu = shown.map(|(_, gpu)| gpu);
        let usage = gpu.and_then(|gpu| gpu.readings.usage);
        // While asleep nothing is read, but it may have a sensor.
        let has_temperature = snapshot.is_none()
            || gpu.is_some_and(|gpu| {
                gpu.asleep
                    || gpu.readings.temperature_celsius.is_some()
                    || gpu.temperatures.is_known()
            });
        let has_power = gpu.is_some_and(|gpu| {
            gpu.asleep || gpu.readings.power_watts.is_some() || gpu.power.is_known()
        });
        let beside = config.beside().filter(|_| config.chart.shown);
        let own_temperature =
            has_temperature && config.temperature && beside != Some(Sensor::Temperature);
        let own_power = has_power && config.power && beside != Some(Sensor::Power);
        let bars_height = gpu.map_or(px(0.), |gpu| {
            GpuBars::height(&gpu.readings, config, size.width)
        });
        let chooser = snapshot
            .as_ref()
            .zip(shown)
            .filter(|(gpus, _)| gpus.gpus.len() > 1)
            .map(|(gpus, (index, _))| Self::chooser(gpus, index));
        let chart_height =
            MetricChart::<GpuChart>::min_height(cx.global::<AppConfig>(), size.width);
        let style = || StyleRefinement::default().w_full();

        let page = div()
            .id("gpu")
            .debug_selector(|| "gpu-page".into())
            .size_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                Heading {
                    page: Page::Gpu,
                    state: EmblemState::of_load(usage),
                    details: snapshot.iter().flat_map(|_| summary(gpu)).collect(),
                    value: Some(
                        reading(cx)
                            .child(format::percent(usage, 0))
                            .into_any_element(),
                    ),
                }
                .element(size.width, cx),
            )
            .children(chooser)
            .child(Self::tabs(config.tab));
        match config.tab {
            GpuTab::Overview => page
                .child(Self::toggles(config, has_temperature, has_power))
                .when(config.chart.shown, |page| {
                    page.child(
                        self.chart
                            .clone()
                            .cached(style().flex_1().min_h(chart_height)),
                    )
                })
                .when(own_temperature, |page| {
                    page.child(TemperatureChart::element(
                        &self.temperature,
                        !config.chart.shown,
                    ))
                })
                .when(own_power, |page| {
                    let is_alone = !config.chart.shown && !own_temperature;
                    page.child(PowerChart::element(&self.power, is_alone))
                })
                .when(bars_height > px(0.), |page| {
                    page.child(self.bars.clone().cached(style().flex_none().h(bars_height)))
                })
                .when(config.details, |page| {
                    page.children(gpu.map(|gpu| {
                        detail_tiles(details(gpu), size.width, Self::MIN_DETAIL_WIDTH, cx)
                            .debug_selector(|| "gpu-details".into())
                    }))
                }),
            GpuTab::Hardware => page.child(hardware_detail::gpu_hardware(gpu, size.width, cx)),
        }
    }

    fn tabs(tab: GpuTab) -> Div {
        let selected = GpuTab::ALL.iter().position(|other| *other == tab);
        hardware_detail::tabs_bar(
            "gpu-tabs",
            "gpu-tabs",
            GpuTab::ALL.map(GpuTab::label),
            selected.unwrap_or_default(),
            |index, _, cx| {
                AppConfig::update(cx, |app| app.gpu.tab = GpuTab::ALL[index]);
            },
        )
    }

    fn chooser(snapshot: &GpuSnapshot, shown: usize) -> Div {
        toggles(snapshot.gpus.iter().enumerate().map(|(index, gpu)| {
            div()
                .min_w_0()
                .debug_selector(|| format!("gpu-{index}"))
                .child(
                    Chip::new(("gpu", index), gpu.info.name.clone())
                        .filter(index == shown)
                        .on_click(move |_, _, cx| {
                            AppConfig::update(cx, |app| app.gpu.selected = index);
                        }),
                )
        }))
    }

    fn toggles(config: GpuConfig, has_temperature: bool, has_power: bool) -> Div {
        let chart = config.chart;
        let temperature = has_temperature && config.temperature;
        let power = has_power && config.power;
        toggles(
            [toggle("Chart", chart.shown, |app, on| {
                app.gpu.chart.shown = on;
            })]
            .into_iter()
            // These only change the charts.
            .chain(
                [
                    toggle("Grid", chart.grid, |app, on| app.gpu.chart.grid = on),
                    toggle("Dots", chart.dots, |app, on| app.gpu.chart.dots = on),
                ]
                .into_iter()
                .filter(|_| chart.shown || temperature || power),
            )
            .chain(has_temperature.then(|| {
                toggle("Temperature", config.temperature, |app, on| {
                    app.gpu.temperature = on;
                })
            }))
            .chain(has_power.then(|| toggle(POWER, config.power, |app, on| app.gpu.power = on)))
            // They take turns, since there is one more axis.
            .chain((chart.shown && temperature).then(|| {
                let on = config.beside() == Some(Sensor::Temperature);
                toggle("Temperature in chart", on, |app, on| {
                    app.gpu.set_beside(Sensor::Temperature, on);
                })
            }))
            .chain((chart.shown && power).then(|| {
                let on = config.beside() == Some(Sensor::Power);
                toggle("Power in chart", on, |app, on| {
                    app.gpu.set_beside(Sensor::Power, on);
                })
            }))
            .chain([
                toggle("Engines", config.engines, |app, on| app.gpu.engines = on),
                toggle("Details", config.details, |app, on| app.gpu.details = on),
            ]),
        )
    }
}

impl Render for GpuPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        adaptive(cx, Self::content)
    }
}

/// The lines under the title.
fn summary(gpu: Option<&Gpu>) -> [SharedString; 2] {
    let Some(gpu) = gpu else {
        return ["No graphics card found".into(), "".into()];
    };
    let state = if gpu.asleep {
        "Asleep to save power".into()
    } else if gpu.readings == GpuReadings::default() {
        "Its driver reports nothing that can be shown".into()
    } else {
        format::gpu_sensors(gpu)
    };
    [gpu.info.name.clone().into(), state]
}

/// Without what this card does not report.
fn details(gpu: &Gpu) -> Vec<(SharedString, SharedString)> {
    let pcie = gpu.pcie.map(|links| {
        let [current, max] = [links.current, links.max].map(format::pcie);
        ("PCIe (max)".into(), format!("{current} ({max})").into())
    });
    let vram_kind = gpu.readings.vram_kind;
    let vram = match (gpu.readings.clocks.memory_mhz, vram_kind) {
        (Some(mhz), _) => {
            let label = match vram_kind {
                Some(kind) => format!("VRAM speed ({})", kind.label()).into(),
                None => "VRAM speed".into(),
            };
            let speed = format::vram_speed(mhz, vram_kind, gpu.info.integrated);
            Some((label, speed))
        }
        (None, Some(kind)) => Some(("VRAM type".into(), kind.label().into())),
        (None, None) => None,
    };
    let kind = gpu.info.integrated.map(|integrated| {
        let kind = if integrated {
            "Integrated GPU"
        } else {
            "Dedicated GPU"
        };
        ("Type".into(), kind.into())
    });
    [
        pcie,
        vram,
        kind,
        Some(("PCI address".into(), gpu.info.address.clone().into())),
    ]
    .into_iter()
    .flatten()
    .collect()
}

impl Plotted for GpuMetric {
    fn label(self) -> &'static str {
        match self {
            Self::Usage => "Usage",
            Self::Render => "3D",
            Self::Compute => "Compute",
            Self::Copy => "Copy",
            Self::VideoDecode => "Video decode",
            Self::VideoEncode => "Video encode",
            Self::Video => "Video",
            Self::Vram => "VRAM",
            Self::Shared => "Shared memory",
        }
    }

    fn color_slot(self) -> usize {
        match self {
            Self::Usage => 0,
            Self::Render => 1,
            Self::Compute => 2,
            Self::Copy => 3,
            Self::VideoDecode | Self::Video => 4,
            Self::VideoEncode => 5,
            Self::Vram => 6,
            Self::Shared => 7,
        }
    }
}

/// The history of the card chosen.
pub struct GpuChart;

impl PageChart for GpuChart {
    const NAME: &'static str = "GpuChart";
    type Snapshot = GpuSnapshot;
    type Metric = GpuMetric;
    const BASE: &'static [GpuMetric] = &[GpuMetric::Usage];

    fn config(app: &AppConfig) -> (ChartConfig, Selection<GpuMetric>) {
        (app.gpu.chart, app.gpu.metrics)
    }

    fn selection(app: &mut AppConfig) -> &mut Selection<GpuMetric> {
        &mut app.gpu.metrics
    }

    fn style(app: &mut AppConfig) -> &mut ChartStyle {
        &mut app.gpu.chart.style
    }

    fn sensors(gpus: &GpuSnapshot, app: &AppConfig) -> Vec<Beside> {
        let Some((_, gpu)) = chosen(gpus, app.gpu) else {
            return Vec::new();
        };
        let readings = &gpu.readings;
        vec![
            Beside::temperature(&gpu.temperatures, readings.temperature_celsius),
            Beside::power(power_label(gpu), &gpu.power, readings.power_watts),
        ]
    }

    fn beside(app: &AppConfig) -> Option<Sensor> {
        app.gpu.beside()
    }

    fn set_beside(app: &mut AppConfig, sensor: Sensor, on: bool) {
        app.gpu.set_beside(sensor, on);
    }

    fn lines<'a>(gpus: &'a GpuSnapshot, app: &AppConfig) -> Option<(&'a Lines<GpuMetric>, u64)> {
        let (_, gpu) = chosen(gpus, app.gpu)?;
        Some((&gpu.history, gpus.history_end))
    }
}

/// How hot the card chosen is.
pub struct GpuTemperature(TopicSubscription<GpuSnapshot>);

impl TemperatureSource for GpuTemperature {
    const NAME: &'static str = "GpuTemperature";

    fn new(cx: &mut Context<TemperatureChart<Self>>) -> Self {
        Self(cx.global::<Hub>().clone().subscribe(cx))
    }

    fn config(app: &AppConfig) -> ChartConfig {
        ChartConfig {
            style: app.gpu.temperature_style,
            ..app.gpu.chart
        }
    }

    fn style(app: &mut AppConfig) -> &mut ChartStyle {
        &mut app.gpu.temperature_style
    }

    fn clock(&self, cx: &App) -> ChartClock {
        self.0.clock(cx)
    }

    fn temperatures(&self, cx: &App) -> Option<(SensorSamples, Option<f32>)> {
        let gpus = self.0.latest(cx)?;
        let (_, gpu) = chosen(&gpus, cx.global::<AppConfig>().gpu)?;
        Some((gpu.temperatures.clone(), gpu.readings.temperature_celsius))
    }
}

/// How much power the card chosen uses.
pub struct GpuPower(TopicSubscription<GpuSnapshot>);

impl PowerSource for GpuPower {
    const NAME: &'static str = "GpuPower";

    fn new(cx: &mut Context<PowerChart<Self>>) -> Self {
        Self(cx.global::<Hub>().clone().subscribe(cx))
    }

    fn config(app: &AppConfig) -> ChartConfig {
        ChartConfig {
            style: app.gpu.power_style,
            ..app.gpu.chart
        }
    }

    fn style(app: &mut AppConfig) -> &mut ChartStyle {
        &mut app.gpu.power_style
    }

    fn clock(&self, cx: &App) -> ChartClock {
        self.0.clock(cx)
    }

    fn power(&self, cx: &App) -> Option<Power> {
        let gpus = self.0.latest(cx)?;
        let (_, gpu) = chosen(&gpus, cx.global::<AppConfig>().gpu)?;
        Some(Power {
            samples: gpu.power.clone(),
            current: gpu.readings.power_watts,
            label: power_label(gpu),
        })
    }
}

pub fn power_label(gpu: &Gpu) -> &'static str {
    if gpu.shares_power() {
        "Power with the CPU"
    } else {
        POWER
    }
}

/// The card's memory, one bar per line, and then its engines, side by side.
struct GpuBars {
    config: GpuConfig,
    gpus: TopicSubscription<GpuSnapshot>,
}

impl GpuBars {
    const GAP: Pixels = px(12.);
    /// Fits "Video decode  100%".
    const MIN_ENGINE_WIDTH: Pixels = px(136.);

    fn new(config: GpuConfig, cx: &mut Context<Self>) -> Self {
        Self {
            config,
            gpus: cx.global::<Hub>().clone().subscribe(cx),
        }
    }

    fn columns(engines: usize, width: Pixels) -> usize {
        ((width / Self::MIN_ENGINE_WIDTH) as usize).clamp(1, engines.max(1))
    }

    /// A cached view is not measured, so its parent must know.
    fn height(readings: &GpuReadings, config: GpuConfig, width: Pixels) -> Pixels {
        let engines = engine_bars(readings, config).len();
        let rows = memory_bars(readings).len() + engines.div_ceil(Self::columns(engines, width));
        MetricBar::HEIGHT * rows as f32 + Self::GAP * rows.saturating_sub(1) as f32
    }

    fn content(&mut self, size: Size<Pixels>, cx: &mut Context<Self>) -> Div {
        let snapshot = self.gpus.latest(cx);
        let shown = snapshot.as_ref().and_then(|gpus| chosen(gpus, self.config));
        let readings = shown.map(|(_, gpu)| gpu.readings).unwrap_or_default();
        let engines = engine_bars(&readings, self.config);
        let columns = Self::columns(engines.len(), size.width);
        div()
            .debug_selector(|| "gpu-bars".into())
            .w_full()
            .flex()
            .flex_col()
            .gap(Self::GAP)
            .children(memory_bars(&readings))
            .when(!engines.is_empty(), |bars| {
                bars.child(
                    div()
                        .grid()
                        .grid_cols(columns as u16)
                        .gap_x_4()
                        .gap_y(Self::GAP)
                        .children(engines),
                )
            })
    }
}

fn memory_bars(readings: &GpuReadings) -> Vec<MetricBar> {
    [("VRAM", readings.vram), ("Shared memory", readings.shared)]
        .into_iter()
        .filter_map(|(label, memory)| {
            let memory = memory?;
            Some(MetricBar::new(
                label,
                label,
                format!(
                    "{} of {}",
                    format::bytes(memory.used),
                    format::bytes(memory.total)
                ),
                format::fraction(memory.used, memory.total),
            ))
        })
        .collect()
}

fn engine_bars(readings: &GpuReadings, config: GpuConfig) -> Vec<MetricBar> {
    let Some(engines) = readings.engines.filter(|_| config.engines) else {
        return Vec::new();
    };
    let GpuEngines {
        render,
        compute,
        copy,
        video,
    } = engines;
    let mut loads = vec![("3D", render), ("Compute", compute), ("Copy", copy)];
    match video {
        VideoUsage::Separate { decode, encode } => {
            loads.extend([("Video decode", decode), ("Video encode", encode)]);
        }
        VideoUsage::Combined(video) => loads.push(("Video", video)),
    }
    loads
        .into_iter()
        .map(|(label, load)| {
            MetricBar::new(label, label, format::percent(Some(load), 0), load / 100.)
        })
        .collect()
}

impl Render for GpuBars {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        super::testing::count_render("GpuBars");
        adaptive(cx, Self::content)
    }
}

#[cfg(test)]
mod tests {
    use gpui::{TestAppContext, size};
    use monitor_core::VramKind;

    use super::*;
    use crate::views::{
        RootView,
        testing::{click, fake_app, fake_gpus, take_renders},
    };

    fn show_page(cx: &mut TestAppContext) {
        cx.update(|cx| AppConfig::update(cx, |app| app.layout.show_alone(Page::Gpu)));
    }

    #[gpui::test]
    fn the_bars_get_the_height_they_need(cx: &mut TestAppContext) {
        let (hub, _engine, wakes) = cx.update(fake_app);
        show_page(cx);
        let (_root, cx) = cx.add_window_view(RootView::new);
        cx.update(|_, cx| hub.deliver_next(&wakes, cx));
        // Two lines of memory, and then the five engines.
        for (width, rows) in [(1200., 3.), (600., 4.), (300., 7.)] {
            // Tall enough not to scroll.
            cx.simulate_resize(size(px(width), px(1400.)));
            cx.run_until_parked();
            let bars = cx.debug_bounds("gpu-bars").unwrap();
            let details = cx.debug_bounds("gpu-details").unwrap();
            assert_eq!(bars.size.height, px(rows * 42. - 12.), "{width} px wide");
            assert_eq!(bars.bottom() + px(16.), details.top(), "{width} px wide");
        }
    }

    #[gpui::test]
    fn the_toggles_and_the_chooser_change_what_is_shown(cx: &mut TestAppContext) {
        let (hub, _engine, wakes) = cx.update(fake_app);
        show_page(cx);
        let (_root, cx) = cx.add_window_view(RootView::new);
        cx.update(|_, cx| hub.deliver_next(&wakes, cx));
        cx.run_until_parked();
        let with_engines = cx.debug_bounds("gpu-bars").unwrap().size.height;
        click("toggle-Engines", cx);
        assert!(cx.debug_bounds("gpu-bars").unwrap().size.height < with_engines);
        click("toggle-Details", cx);
        assert!(cx.debug_bounds("gpu-details").is_none());
        click("toggle-Temperature", cx);
        click("toggle-Power", cx);
        click("toggle-Chart", cx);
        assert!(cx.debug_bounds("toggle-Grid").is_none(), "of no use now");

        // The second card reports nothing.
        click("gpu-1", cx);
        assert_eq!(cx.update(|_, cx| cx.global::<AppConfig>().gpu.selected), 1);
        assert!(cx.debug_bounds("gpu-bars").is_none());
    }

    #[gpui::test]
    fn the_temperature_or_the_power_can_join_the_usage(cx: &mut TestAppContext) {
        let (hub, _engine, wakes) = cx.update(fake_app);
        cx.update(|cx| {
            AppConfig::update(cx, |app| {
                app.appearance.reduced_motion = true;
                app.layout.show_alone(Page::Gpu);
            });
        });
        let (_root, cx) = cx.add_window_view(RootView::new);
        cx.simulate_resize(size(px(1000.), px(1500.)));
        cx.update(|_, cx| hub.deliver_next(&wakes, cx));
        cx.run_until_parked();
        for (toggle, moved, stays) in [
            ("toggle-Power in chart", "GpuPower", "GpuTemperature"),
            ("toggle-Temperature in chart", "GpuTemperature", "GpuPower"),
        ] {
            click(toggle, cx);
            assert!(cx.debug_bounds(moved).is_none(), "{moved}");
            assert!(cx.debug_bounds(stays).is_some(), "{stays}");
        }
        // Hidden, it leaves the chart too.
        click("toggle-Temperature", cx);
        assert_eq!(
            cx.update(|_, cx| cx.global::<AppConfig>().gpu.beside()),
            None
        );
        click("GpuChart", cx);
        click("choice-Temperature", cx);
        let shown = cx.update(|_, cx| cx.global::<AppConfig>().gpu.beside());
        assert_eq!(shown, Some(Sensor::Temperature), "and is shown for it");
    }

    #[gpui::test]
    fn an_animation_frame_rebuilds_only_its_own_view(cx: &mut TestAppContext) {
        let (hub, _engine, wakes) = cx.update(fake_app);
        show_page(cx);
        let (root, cx) = cx.add_window_view(RootView::new);
        cx.update(|_, cx| hub.deliver_next(&wakes, cx));
        cx.run_until_parked();
        let page = root.read_with(cx, |root, cx| root.workspace.read(cx).view(Page::Gpu));
        let page = page.unwrap().downcast::<GpuPage>().unwrap();
        let bars = page.read_with(cx, |page, _| page.bars.clone());
        take_renders();
        bars.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        assert_eq!(take_renders(), [("GpuBars", 1)].into());
    }

    #[test]
    fn a_card_that_is_gone_is_replaced_by_the_first() {
        let mut config = AppConfig::default().gpu;
        let snapshot = fake_gpus();
        config.selected = 1;
        assert_eq!(chosen(&snapshot, config).unwrap().0, 1);
        config.selected = 2;
        assert_eq!(chosen(&snapshot, config).unwrap().0, 0);
        assert!(chosen(&GpuSnapshot::default(), config).is_none());
    }

    #[test]
    fn unmeasured_readings_are_not_shown_as_zero() {
        let config = AppConfig::default().gpu;
        let gpu = &fake_gpus().gpus[1];
        assert!(memory_bars(&gpu.readings).is_empty());
        assert!(engine_bars(&gpu.readings, config).is_empty());
        let labels: Vec<_> = details(gpu).into_iter().map(|(label, _)| label).collect();
        assert_eq!(labels, ["PCI address"]);
    }

    #[test]
    fn the_kind_of_memory_is_in_the_title_of_its_speed() {
        let mut gpu = fake_gpus().gpus.remove(1);
        gpu.readings.clocks.memory_mhz = Some(1000.);
        assert_eq!(details(&gpu)[0], ("VRAM speed".into(), "1000 MHz".into()));
        gpu.readings.vram_kind = Some(VramKind::Gddr6);
        let expected = ("VRAM speed (GDDR6)".into(), "16000 MT/s".into());
        assert_eq!(details(&gpu)[0], expected);
        gpu.readings.clocks.memory_mhz = None;
        assert_eq!(details(&gpu)[0], ("VRAM type".into(), "GDDR6".into()));
    }

    #[gpui::test]
    fn the_hardware_tab_shows_gpu_details(cx: &mut TestAppContext) {
        let (hub, _engine, wakes) = cx.update(fake_app);
        show_page(cx);
        let (_root, cx) = cx.add_window_view(RootView::new);
        cx.update(|_, cx| hub.deliver_next(&wakes, cx));
        cx.run_until_parked();
        assert!(cx.debug_bounds("gpu-hardware").is_none());
        cx.update(|_, cx| AppConfig::update(cx, |app| app.gpu.tab = GpuTab::Hardware));
        cx.run_until_parked();
        assert!(cx.debug_bounds("gpu-hardware").is_some());
    }
}
