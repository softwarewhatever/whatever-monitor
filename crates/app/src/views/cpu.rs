use gpui::{
    App, Context, Div, Entity, IntoElement, Pixels, Render, SharedString, Size, StyleRefinement,
    Subscription, Window, div, prelude::*, px,
};
use monitor_core::{CoreUsage, CpuSensors, CpuSnapshot, SensorSamples};
use monitor_design::{
    ChartClass, ChartStyle, Choice, ClickMenu, EmblemState, MetricBar, Series, TabularNumbers,
    Theme, TypeScaleExt, type_scale,
};

use super::{
    chart::{
        Axes, Beside, Legend, MIN_CHART_HEIGHT, ValueAxis, history_chart, small_history_chart,
    },
    hardware_detail,
    page::{Heading, adaptive, reading, toggle, toggles},
    power::{POWER, Power, PowerChart, PowerSource},
    sidebar::Summary,
    temperature::{TemperatureChart, TemperatureSource},
};
use crate::{
    config::{AppConfig, ChartConfig, CpuChartMode, CpuConfig, CpuTab, Sensor},
    format,
    hub::{ChartClock, Hub, TopicSubscription},
    layout::Page,
};

impl CpuTab {
    const ALL: [Self; 2] = [Self::Overview, Self::Hardware];

    fn label(self) -> &'static str {
        match self {
            Self::Overview => "Overview",
            Self::Hardware => "Hardware",
        }
    }
}

/// Lays out the total, the chart and the core bars. Those animate on their own schedules, so each is
/// a cached view. Only leaves may be: redrawing a cached view turns caching off for everything
/// inside it.
pub struct CpuPage {
    config: CpuConfig,
    cpu: TopicSubscription<CpuSnapshot>,
    total: Entity<CpuTotal>,
    chart: Entity<CpuChart>,
    temperature: Entity<TemperatureChart<CpuTemperature>>,
    power: Entity<PowerChart<CpuPower>>,
    cores: Entity<CoreBars>,
    _config: Subscription,
}

impl CpuPage {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let config = cx.global::<AppConfig>().cpu;
        Self {
            config,
            cpu: cx.global::<Hub>().clone().subscribe(cx),
            total: cx.new(CpuTotal::new),
            chart: cx.new(|cx| CpuChart::new(config, cx)),
            temperature: cx.new(TemperatureChart::new),
            power: cx.new(PowerChart::new),
            cores: cx.new(|cx| CoreBars::new(config, cx)),
            _config: cx.observe_global::<AppConfig>(|this, cx| {
                let config = cx.global::<AppConfig>().cpu;
                if this.config != config {
                    this.config = config;
                    this.chart
                        .update(cx, |chart, cx| chart.set_config(config, cx));
                    this.cores
                        .update(cx, |cores, cx| cores.set_config(config, cx));
                    cx.notify();
                }
            }),
        }
    }

    fn content(&mut self, size: Size<Pixels>, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let config = self.config;
        let snapshot = self.cpu.latest(cx);
        let usage = snapshot.as_ref().and_then(|cpu| cpu.usage.as_ref());
        let has_temperature = snapshot.as_ref().is_none_or(|cpu| {
            cpu.sensors.temperature_celsius.is_some() || cpu.temperatures.is_known()
        });
        let has_power = snapshot
            .as_ref()
            .is_some_and(|cpu| cpu.sensors.power_watts.is_some() || cpu.power.is_known());
        let has_sleep = usage.is_none_or(|usage| {
            let mut cores = usage.cores.iter();
            cores.any(|core| core.asleep.is_some())
        });
        let core_count = usage.map_or(0, |usage| usage.cores.len());
        let chart_height = match config.mode {
            CpuChartMode::CoreCharts => {
                let count = snapshot.as_ref().map_or(0, |cpu| cpu.core_history.len());
                CoreCharts::min_height(count, size.width).max(MIN_CHART_HEIGHT)
            }
            CpuChartMode::Overall | CpuChartMode::PerCore if beside(config).is_some() => {
                MIN_CHART_HEIGHT + Legend::height(2, size.width) + Legend::GAP
            }
            CpuChartMode::Overall | CpuChartMode::PerCore => MIN_CHART_HEIGHT,
        };
        let beside = beside(config).filter(|_| config.chart.shown);
        let own_temperature =
            has_temperature && config.temperature && beside != Some(Sensor::Temperature);
        let own_power = has_power && config.power && beside != Some(Sensor::Power);
        let style = || StyleRefinement::default().w_full();

        let page = div()
            .id("cpu")
            .debug_selector(|| "cpu-page".into())
            .size_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                Heading {
                    page: Page::Cpu,
                    state: EmblemState::of_load(usage.map(|usage| usage.total)),
                    details: snapshot
                        .iter()
                        .flat_map(|cpu| {
                            [
                                format::cpu_info(&cpu.info),
                                format::cpu_sensors(&cpu.sensors),
                            ]
                        })
                        .collect(),
                    value: Some(
                        self.total
                            .clone()
                            .cached(
                                StyleRefinement::default()
                                    .flex_none()
                                    .w(CpuTotal::WIDTH)
                                    .h(CpuTotal::HEIGHT),
                            )
                            .into_any_element(),
                    ),
                }
                .element(size.width, cx),
            )
            .child(Self::tabs(config.tab));
        match config.tab {
            CpuTab::Overview => page
                .child(Self::toggles(config, has_temperature, has_power, has_sleep))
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
                .when(config.core_bars, |page| {
                    page.child(
                        self.cores.clone().cached(
                            style()
                                .flex_none()
                                .h(CoreBars::height(core_count, size.width)),
                        ),
                    )
                }),
            CpuTab::Hardware => page.child(hardware_detail::cpu_hardware(
                snapshot.as_deref(),
                size.width,
                cx,
            )),
        }
    }

    fn tabs(tab: CpuTab) -> Div {
        let selected = CpuTab::ALL.iter().position(|other| *other == tab);
        hardware_detail::tabs_bar(
            "cpu-tabs",
            "cpu-tabs",
            CpuTab::ALL.map(CpuTab::label),
            selected.unwrap_or_default(),
            |index, _, cx| {
                AppConfig::update(cx, |app| app.cpu.tab = CpuTab::ALL[index]);
            },
        )
    }

    fn toggles(
        config: CpuConfig,
        has_temperature: bool,
        has_power: bool,
        has_sleep: bool,
    ) -> impl IntoElement {
        let chart = config.chart;
        let temperature = has_temperature && config.temperature;
        let power = has_power && config.power;
        let per_core = config.mode != CpuChartMode::Overall;
        let separate = config.mode == CpuChartMode::CoreCharts;
        // Each with whether it changes anything as things are.
        let all = [
            (
                true,
                toggle("Chart", chart.shown, |app, on| app.cpu.chart.shown = on),
            ),
            (
                chart.shown,
                toggle("Per core", per_core, |app, on| {
                    app.cpu.mode = if on {
                        CpuChartMode::PerCore
                    } else {
                        CpuChartMode::Overall
                    };
                }),
            ),
            (
                chart.shown && per_core,
                toggle("Separate charts", separate, |app, on| {
                    app.cpu.mode = if on {
                        CpuChartMode::CoreCharts
                    } else {
                        CpuChartMode::PerCore
                    };
                }),
            ),
            (
                chart.shown || temperature || power,
                toggle("Grid", chart.grid, |app, on| app.cpu.chart.grid = on),
            ),
            (
                (chart.shown && !separate) || temperature || power,
                toggle("Dots", chart.dots, |app, on| app.cpu.chart.dots = on),
            ),
            (
                has_temperature,
                toggle("Temperature", config.temperature, |app, on| {
                    app.cpu.temperature = on;
                }),
            ),
            (
                has_power,
                toggle(POWER, config.power, |app, on| app.cpu.power = on),
            ),
            // These two take turns, since there is one more axis.
            (
                chart.shown && !separate && temperature,
                toggle(
                    "Temperature in chart",
                    config.beside() == Some(Sensor::Temperature),
                    |app, on| app.cpu.set_beside(Sensor::Temperature, on),
                ),
            ),
            (
                chart.shown && !separate && power,
                toggle(
                    "Power in chart",
                    config.beside() == Some(Sensor::Power),
                    |app, on| app.cpu.set_beside(Sensor::Power, on),
                ),
            ),
            (
                true,
                toggle("Core bars", config.core_bars, |app, on| {
                    app.cpu.core_bars = on;
                }),
            ),
            (
                has_sleep && (config.core_bars || (chart.shown && separate)),
                toggle("Sleep", config.sleep, |app, on| app.cpu.sleep = on),
            ),
        ];
        toggles(
            all.into_iter()
                .filter(|(is_useful, _)| *is_useful)
                .map(|(_, toggle)| toggle),
        )
    }
}

impl Render for CpuPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        adaptive(cx, Self::content)
    }
}

/// What the sidebar shows: the whole CPU, even if the page shows each core.
pub fn summary(cpu: &CpuSnapshot, app: &AppConfig) -> Summary {
    Summary {
        style: app.cpu.chart.style,
        lines: vec![(cpu.history.clone(), 0)],
        end: cpu.history_end,
        reading: format::percent(cpu.usage.as_ref().map(|usage| usage.total), 0),
    }
}

pub struct CpuTemperature(TopicSubscription<CpuSnapshot>);

impl TemperatureSource for CpuTemperature {
    const NAME: &'static str = "CpuTemperature";

    fn new(cx: &mut Context<TemperatureChart<Self>>) -> Self {
        Self(cx.global::<Hub>().clone().subscribe(cx))
    }

    fn config(app: &AppConfig) -> ChartConfig {
        ChartConfig {
            style: app.cpu.temperature_style,
            ..app.cpu.chart
        }
    }

    fn style(app: &mut AppConfig) -> &mut ChartStyle {
        &mut app.cpu.temperature_style
    }

    fn clock(&self, cx: &App) -> ChartClock {
        self.0.clock(cx)
    }

    fn temperatures(&self, cx: &App) -> Option<(SensorSamples, Option<f32>)> {
        let cpu = self.0.latest(cx)?;
        Some((cpu.temperatures.clone(), cpu.sensors.temperature_celsius))
    }
}

pub struct CpuPower(TopicSubscription<CpuSnapshot>);

impl PowerSource for CpuPower {
    const NAME: &'static str = "CpuPower";

    fn new(cx: &mut Context<PowerChart<Self>>) -> Self {
        Self(cx.global::<Hub>().clone().subscribe(cx))
    }

    fn config(app: &AppConfig) -> ChartConfig {
        ChartConfig {
            style: app.cpu.power_style,
            ..app.cpu.chart
        }
    }

    fn style(app: &mut AppConfig) -> &mut ChartStyle {
        &mut app.cpu.power_style
    }

    fn clock(&self, cx: &App) -> ChartClock {
        self.0.clock(cx)
    }

    fn power(&self, cx: &App) -> Option<Power> {
        let cpu = self.0.latest(cx)?;
        Some(Power {
            samples: cpu.power.clone(),
            current: cpu.sensors.power_watts,
            label: POWER,
        })
    }
}

/// The total usage.
struct CpuTotal {
    cpu: TopicSubscription<CpuSnapshot>,
}

impl CpuTotal {
    /// Fits "100%".
    const WIDTH: Pixels = px(96.);
    const HEIGHT: Pixels = px(40.);

    fn new(cx: &mut Context<Self>) -> Self {
        Self {
            cpu: cx.global::<Hub>().clone().subscribe(cx),
        }
    }
}

impl Render for CpuTotal {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        super::testing::count_render("CpuTotal");
        let snapshot = self.cpu.latest(cx);
        let total = snapshot.and_then(|cpu| cpu.usage.as_ref().map(|usage| usage.total));
        reading(cx)
            .size_full()
            .text_right()
            .child(format::percent(total, 0))
    }
}

/// The CPU history, in one chart or in one for each core. A click on it offers both. It draws whatever its config says and does
/// not know where that comes from.
struct CpuChart {
    config: CpuConfig,
    cpu: TopicSubscription<CpuSnapshot>,
}

impl CpuChart {
    fn new(config: CpuConfig, cx: &mut Context<Self>) -> Self {
        Self {
            config,
            cpu: cx.global::<Hub>().clone().subscribe(cx),
        }
    }

    fn set_config(&mut self, config: CpuConfig, cx: &mut Context<Self>) {
        if self.config != config {
            self.config = config;
            cx.notify();
        }
    }
}

impl Render for CpuChart {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        super::testing::count_render("CpuChart");
        adaptive(cx, Self::content)
    }
}

impl CpuChart {
    fn content(&mut self, size: Size<Pixels>, cx: &mut Context<Self>) -> ClickMenu {
        let current = self.config.mode;
        let choices = [
            ("Overall", CpuChartMode::Overall),
            ("Per core", CpuChartMode::PerCore),
            ("Separate charts", CpuChartMode::CoreCharts),
        ]
        .map(|(label, mode)| {
            Choice::new(label, mode == current, move |cx| {
                AppConfig::update(cx, |app| app.cpu.mode = mode);
            })
        });
        let is_group = current == CpuChartMode::PerCore;
        let (class, style) = if is_group {
            (ChartClass::Group, self.config.core_style)
        } else {
            (ChartClass::Values, self.config.chart.style)
        };
        let style = class.resolve(style);
        let snapshot = self.cpu.latest(cx);
        let beside = beside(self.config);
        let color = Beside::color([].into_iter(), cx);
        let sensors = snapshot
            .as_deref()
            .filter(|_| current != CpuChartMode::CoreCharts)
            .map(sensors);
        let sensors = sensors.into_iter().flatten().filter(Beside::is_known);
        let sensors = sensors.map(|it| {
            let is_shown = Some(it.sensor) == beside;
            it.choice(is_shown, color, |app, sensor, on| {
                app.cpu.set_beside(sensor, on);
            })
        });
        ClickMenu::new(
            "CpuChart",
            self.chart(style, size, cx),
            choices.into_iter().chain(sensors),
        )
        .styles(class, style, move |style, cx| {
            AppConfig::update(cx, |app| {
                if is_group {
                    app.cpu.core_style = style;
                } else {
                    app.cpu.chart.style = style;
                }
            });
        })
    }
}

/// What is in the main chart too. There is no place for it in those of each core.
fn beside(config: CpuConfig) -> Option<Sensor> {
    let is_one_chart = config.mode != CpuChartMode::CoreCharts;
    config.beside().filter(|_| is_one_chart)
}

/// What can be.
fn sensors(cpu: &CpuSnapshot) -> [Beside; 2] {
    let CpuSensors {
        temperature_celsius,
        power_watts,
        ..
    } = cpu.sensors;
    [
        Beside::temperature(&cpu.temperatures, temperature_celsius),
        Beside::power(POWER, &cpu.power, power_watts),
    ]
}

/// How the usage is written under the pointer.
fn named(series: Series, name: impl Into<SharedString>) -> Series {
    series.named(name, |value| ValueAxis::PERCENT.reading(value))
}

impl CpuChart {
    fn chart(&mut self, style: ChartStyle, size: Size<Pixels>, cx: &mut Context<Self>) -> Div {
        let color = Theme::of(cx).primary;
        let snapshot = self.cpu.latest(cx);
        let snapshot = snapshot.as_ref();
        let config = self.config.chart;
        let series = match self.config.mode {
            CpuChartMode::Overall => {
                snapshot.map(|cpu| vec![named(Series::area(cpu.history.clone(), color), "Usage")])
            }
            // One color for all: there are more cores than colors anyone can tell apart, and the
            // bars below already identify each core.
            CpuChartMode::PerCore => snapshot.map(|cpu| {
                cpu.core_history
                    .iter()
                    .map(|core| {
                        let series = Series::faint(core.samples.clone(), color);
                        named(series, format!("Core {}", core.id))
                    })
                    .collect()
            }),
            CpuChartMode::CoreCharts => {
                if snapshot.is_some_and(|cpu| !cpu.core_history.is_empty()) {
                    return CoreCharts::content(self, size, cx);
                }
                None
            }
        };
        let end = snapshot.map_or(0, |cpu| cpu.history_end);
        let chosen = beside(self.config);
        let beside = snapshot.and_then(|cpu| {
            let mut sensors = sensors(cpu).into_iter();
            sensors.find(|it| Some(it.sensor) == chosen && it.is_known())
        });
        let beside_color = Beside::color([].into_iter(), cx);
        let (beside_line, right) = beside.as_ref().map(|it| it.plot(beside_color)).unzip();
        let series = series.map(|mut series: Vec<Series>| {
            series.extend(beside_line);
            (series, end)
        });
        let axes = Axes {
            right,
            ..Axes::new(ValueAxis::PERCENT, 1, self.cpu.clock(cx))
        };
        let Some(beside) = beside else {
            return history_chart(series, None, config, axes, style, cx);
        };
        let usage = snapshot.and_then(|cpu| Some(cpu.usage.as_ref()?.total));
        let label = match self.config.mode {
            CpuChartMode::PerCore => "Cores",
            _ => "Usage",
        };
        let legend = vec![
            (label.into(), format::percent(usage, 0), color),
            beside.legend(beside_color),
        ];
        let legend = Legend::render(legend, size.width, cx);
        history_chart(series, Some(legend), config, axes, style, cx)
    }
}

/// What is said next to a core's name: its clock, or that it is asleep. The kernel still reports a
/// clock then, but the core is not running at it.
fn core_detail(
    id: u32,
    usage: Option<&CoreUsage>,
    sensors: &CpuSensors,
    config: CpuConfig,
) -> Option<SharedString> {
    if config.sleep && usage.is_some_and(CoreUsage::is_asleep) {
        return Some("Asleep".into());
    }
    sensors.core_mhz(id).map(format::gigahertz)
}

/// The layout of [`CpuChartMode::CoreCharts`].
struct CoreCharts;

impl CoreCharts {
    const GAP: Pixels = px(12.);
    const MAX_COLUMNS: usize = 6;
    /// Fits "Core 15  4.7 GHz  100%".
    const MIN_WIDTH: Pixels = px(136.);
    const MIN_HEIGHT: Pixels = px(84.);

    /// As many as fit, or fewer if that leaves no gap in the last row.
    fn columns(count: usize, width: Pixels) -> usize {
        let fitting = ((width + Self::GAP) / (Self::MIN_WIDTH + Self::GAP)) as usize;
        let most = fitting.clamp(1, Self::MAX_COLUMNS).min(count.max(1));
        (most.div_ceil(2)..=most)
            .rev()
            .find(|columns| count.is_multiple_of(*columns))
            .unwrap_or(most)
    }

    /// The least height `count` charts need. They grow if there is more.
    fn min_height(count: usize, width: Pixels) -> Pixels {
        let rows = count.div_ceil(Self::columns(count, width));
        let gaps = rows.saturating_sub(1);
        Self::MIN_HEIGHT * rows as f32 + Self::GAP * gaps as f32
    }

    fn content(view: &mut CpuChart, size: Size<Pixels>, cx: &mut Context<CpuChart>) -> Div {
        let config = view.config;
        let snapshot = view.cpu.latest(cx);
        let snapshot = snapshot.as_ref();
        let scheme = Theme::of(cx);
        let (color, label_color) = (scheme.primary, scheme.on_surface_variant);
        let count = snapshot.map_or(0, |cpu| cpu.core_history.len());
        let columns = Self::columns(count, size.width);
        let axes = Axes::new(ValueAxis::PERCENT, 1, view.cpu.clock(cx));

        div()
            .debug_selector(|| "core-charts".into())
            .size_full()
            .grid()
            .grid_cols(columns as u16)
            .grid_rows(count.div_ceil(columns) as u16)
            .gap(Self::GAP)
            .children(snapshot.into_iter().flat_map(|cpu| {
                cpu.core_history.iter().map(|core| {
                    let id = core.id;
                    let usage = cpu
                        .usage
                        .as_ref()
                        .and_then(|usage| usage.cores.iter().find(|core| core.id == id));
                    let detail = core_detail(id, usage, &cpu.sensors, config);
                    let series = Series::small_area(core.samples.clone(), color);
                    let series = named(series, format!("Core {id}"));
                    div()
                        .min_w_0()
                        .min_h_0()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .flex_none()
                                .flex()
                                .gap_2()
                                .type_style(type_scale::BODY_SMALL)
                                .tabular_numbers()
                                .child(
                                    div()
                                        .flex_none()
                                        .text_color(label_color)
                                        .child(format!("Core {id}")),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_color(label_color)
                                        .opacity(0.7)
                                        .children(detail),
                                )
                                .child(format::percent(usage.and_then(|core| core.usage), 0)),
                        )
                        .child(div().flex_1().min_h_0().child(small_history_chart(
                            id,
                            series,
                            cpu.history_end,
                            config.chart,
                            &axes,
                            cx,
                        )))
                })
            }))
    }
}

struct CoreBars {
    config: CpuConfig,
    cpu: TopicSubscription<CpuSnapshot>,
}

impl CoreBars {
    const ROW_GAP: Pixels = px(12.);
    const MAX_COLUMNS: u16 = 4;
    /// Fits "Core 15  4.7 GHz  100%".
    const MIN_COLUMN_WIDTH: Pixels = px(136.);

    fn new(config: CpuConfig, cx: &mut Context<Self>) -> Self {
        Self {
            config,
            cpu: cx.global::<Hub>().clone().subscribe(cx),
        }
    }

    fn set_config(&mut self, config: CpuConfig, cx: &mut Context<Self>) {
        if self.config != config {
            self.config = config;
            cx.notify();
        }
    }

    fn columns(width: Pixels) -> u16 {
        ((width / Self::MIN_COLUMN_WIDTH) as u16).clamp(1, Self::MAX_COLUMNS)
    }

    /// The height `count` bars need. A cached view is not measured, so its parent must know.
    fn height(count: usize, width: Pixels) -> Pixels {
        let rows = count.div_ceil(Self::columns(width).into());
        let gaps = rows.saturating_sub(1);
        MetricBar::HEIGHT * rows as f32 + Self::ROW_GAP * gaps as f32
    }

    fn content(&mut self, size: Size<Pixels>, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let snapshot = self.cpu.latest(cx);
        let usage = snapshot.as_ref().and_then(|cpu| cpu.usage.as_ref());
        let cores = usage
            .map(|usage| usage.cores.as_slice())
            .unwrap_or_default();
        div()
            .debug_selector(|| "cores".into())
            .w_full()
            .grid()
            .grid_cols(Self::columns(size.width))
            .gap_x_4()
            .gap_y(Self::ROW_GAP)
            .children(cores.iter().map(|core| {
                let detail = snapshot
                    .as_ref()
                    .and_then(|cpu| core_detail(core.id, Some(core), &cpu.sensors, self.config));
                MetricBar::new(
                    ("core", core.id),
                    format!("Core {}", core.id),
                    format::percent(core.usage, 0),
                    core.usage.unwrap_or_default() / 100.,
                )
                .detail(detail)
            }))
    }
}

impl Render for CoreBars {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        super::testing::count_render("CoreBars");
        adaptive(cx, Self::content)
    }
}

#[cfg(test)]
mod tests {
    use gpui::{TestAppContext, size};
    use monitor_core::CoreClock;

    use super::*;
    use crate::views::{
        RootView,
        testing::{click, fake_app, take_renders},
    };

    #[gpui::test]
    fn an_animation_frame_rebuilds_only_its_own_view(cx: &mut TestAppContext) {
        let (hub, _engine, wakes) = cx.update(fake_app);
        let (root, cx) = cx.add_window_view(RootView::new);
        cx.update(|_, cx| hub.deliver_next(&wakes, cx));
        cx.run_until_parked();

        let page = root.read_with(cx, |root, cx| root.workspace.read(cx).view(Page::Cpu));
        let page = page.unwrap().downcast::<CpuPage>().unwrap();
        let chart = page.read_with(cx, |page, _| page.chart.clone());
        take_renders();
        // What an animation frame does.
        chart.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        assert_eq!(take_renders(), [("CpuChart", 1)].into());

        let total = page.read_with(cx, |page, _| page.total.clone());
        total.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        assert_eq!(take_renders(), [("CpuTotal", 1)].into());
    }

    #[gpui::test]
    fn the_core_bars_get_the_height_they_need(cx: &mut TestAppContext) {
        let (hub, _engine, wakes) = cx.update(fake_app);
        let (_root, cx) = cx.add_window_view(RootView::new);
        cx.update(|_, cx| hub.deliver_next(&wakes, cx));
        for (width, rows) in [(1200., 2.), (800., 2.), (500., 4.), (300., 8.)] {
            // Tall enough not to scroll.
            cx.simulate_resize(size(px(width), px(1600.)));
            cx.run_until_parked();
            let page = cx.debug_bounds("cpu-page").unwrap();
            let cores = cx.debug_bounds("cores").unwrap();
            assert_eq!(cores.size.height, px(rows * 42. - 12.), "{width} px wide");
            assert_eq!(cores.bottom(), page.bottom(), "{width} px wide");
        }
    }

    #[gpui::test]
    fn the_toggles_change_the_config_and_what_is_shown(cx: &mut TestAppContext) {
        let (hub, _engine, wakes) = cx.update(fake_app);
        let (_root, cx) = cx.add_window_view(RootView::new);
        cx.update(|_, cx| hub.deliver_next(&wakes, cx));
        cx.run_until_parked();
        assert!(cx.debug_bounds("cores").is_some());

        click("toggle-Core bars", cx);
        assert!(!cx.update(|_, cx| cx.global::<AppConfig>().cpu.core_bars));
        assert!(cx.debug_bounds("cores").is_none());

        click("toggle-Temperature", cx);
        click("toggle-Power", cx);
        click("toggle-Chart", cx);
        assert!(cx.debug_bounds("toggle-Grid").is_none(), "of no use now");
        take_renders();
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        assert!(!take_renders().contains_key("CpuChart"));
    }

    #[gpui::test]
    fn the_chart_follows_the_app_config(cx: &mut TestAppContext) {
        let (_hub, _engine, _wakes) = cx.update(fake_app);
        let page = cx.update(|cx| cx.new(CpuPage::new));
        let config = CpuConfig {
            tab: CpuTab::Overview,
            chart: ChartConfig {
                shown: true,
                dots: false,
                grid: false,
                style: ChartStyle::Bars,
            },
            mode: CpuChartMode::PerCore,
            core_style: ChartStyle::Dense,
            temperature: true,
            temperature_style: ChartStyle::Automatic,
            beside: Some(Sensor::Power),
            power: true,
            power_style: ChartStyle::Automatic,
            core_bars: true,
            sleep: true,
        };
        cx.update(|cx| AppConfig::update(cx, |app| app.cpu = config));
        cx.run_until_parked();
        let shown = page.read_with(cx, |page, cx| page.chart.read(cx).config);
        assert_eq!(shown, config);
    }

    #[gpui::test]
    fn the_temperature_or_the_power_can_join_the_usage(cx: &mut TestAppContext) {
        let (hub, _engine, wakes) = cx.update(fake_app);
        cx.update(|cx| AppConfig::update(cx, |app| app.appearance.reduced_motion = true));
        let (_root, cx) = cx.add_window_view(RootView::new);
        cx.simulate_resize(size(px(1000.), px(1300.)));
        cx.update(|_, cx| hub.deliver_next(&wakes, cx));
        cx.run_until_parked();
        let config =
            |cx: &mut gpui::VisualTestContext| cx.update(|_, cx| cx.global::<AppConfig>().cpu);
        assert!(cx.debug_bounds("CpuTemperature").is_some());
        click("toggle-Temperature in chart", cx);
        assert_eq!(config(cx).beside, Some(Sensor::Temperature));
        assert!(cx.debug_bounds("CpuTemperature").is_none(), "it moved");
        assert!(cx.debug_bounds("CpuPower").is_some());

        // There is one axis for them, so they take turns.
        click("toggle-Power in chart", cx);
        assert_eq!(config(cx).beside, Some(Sensor::Power));
        assert!(cx.debug_bounds("CpuPower").is_none(), "it moved");
        assert!(cx.debug_bounds("CpuTemperature").is_some(), "it is back");

        // The same from the menu of the chart, which also has the styles.
        click("CpuChart", cx);
        click("style-Bars", cx);
        assert_eq!(config(cx).chart.style, ChartStyle::Bars);
        click("choice-Power", cx);
        assert_eq!(config(cx).beside, None);
        assert!(cx.debug_bounds("CpuPower").is_some());

        // There is no place for it in a chart of each core.
        cx.update(|_, cx| {
            AppConfig::update(cx, |app| {
                app.cpu.beside = Some(Sensor::Temperature);
                app.cpu.mode = CpuChartMode::CoreCharts;
            });
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("CpuTemperature").is_some());
        for toggle in ["toggle-Temperature in chart", "toggle-Power in chart"] {
            assert!(cx.debug_bounds(toggle).is_none());
        }
    }

    #[gpui::test]
    fn the_pointer_shows_what_was_measured(cx: &mut TestAppContext) {
        let (hub, _engine, wakes) = cx.update(fake_app);
        cx.update(|cx| AppConfig::update(cx, |app| app.appearance.reduced_motion = true));
        let (_root, cx) = cx.add_window_view(RootView::new);
        cx.simulate_resize(size(px(1000.), px(1300.)));
        cx.update(|_, cx| hub.deliver_next(&wakes, cx));
        cx.run_until_parked();
        for style in ChartClass::Values.styles() {
            cx.update(|_, cx| AppConfig::update(cx, |app| app.cpu.chart.style = *style));
            cx.run_until_parked();
            assert!(cx.debug_bounds("readout").is_none());
            let chart = cx.debug_bounds("CpuChart").unwrap();
            // The latest samples are at the right.
            let position = gpui::point(chart.right() - px(60.), chart.center().y);
            cx.simulate_mouse_move(position, None, gpui::Modifiers::default());
            cx.run_until_parked();
            assert!(cx.debug_bounds("readout").is_some(), "{style:?}");
            let away = gpui::point(px(1.), px(1.));
            cx.simulate_mouse_move(away, None, gpui::Modifiers::default());
            cx.run_until_parked();
        }
    }

    #[test]
    fn a_sleeping_core_has_no_clock() {
        let sensors = CpuSensors {
            clocks: vec![CoreClock { id: 3, mhz: 4400. }],
            ..Default::default()
        };
        let mut config = AppConfig::default().cpu;
        let detail = |asleep, config| {
            let core = CoreUsage {
                id: 3,
                usage: Some(0.),
                asleep,
            };
            core_detail(3, Some(&core), &sensors, config)
        };
        assert_eq!(detail(Some(97), config), Some("Asleep".into()));
        assert_eq!(detail(Some(20), config), Some("4.4 GHz".into()));
        assert_eq!(detail(None, config), Some("4.4 GHz".into()), "not known");
        config.sleep = false;
        assert_eq!(detail(Some(97), config), Some("4.4 GHz".into()));
    }

    #[gpui::test]
    fn sleep_can_be_turned_off_where_it_is_shown(cx: &mut TestAppContext) {
        let (hub, _engine, wakes) = cx.update(fake_app);
        let (_root, cx) = cx.add_window_view(RootView::new);
        cx.update(|_, cx| hub.deliver_next(&wakes, cx));
        cx.run_until_parked();
        click("toggle-Sleep", cx);
        assert!(!cx.update(|_, cx| cx.global::<AppConfig>().cpu.sleep));
        click("toggle-Core bars", cx);
        assert!(cx.debug_bounds("toggle-Sleep").is_none(), "of no use now");
    }

    #[test]
    fn core_charts_fill_their_rows_if_they_can() {
        assert_eq!(CoreCharts::columns(16, px(790.)), 4, "and not 5");
        assert_eq!(CoreCharts::columns(12, px(1200.)), 6);
        assert_eq!(CoreCharts::columns(7, px(790.)), 5, "nothing divides 7");
        assert_eq!(CoreCharts::columns(2, px(1200.)), 2);
        assert_eq!(CoreCharts::columns(16, px(222.)), 1, "in a split");
        assert_eq!(CoreCharts::columns(0, px(790.)), 1);
        assert_eq!(CoreCharts::min_height(16, px(790.)), px(4. * 96. - 12.));
    }

    #[gpui::test]
    fn each_core_can_have_its_own_chart(cx: &mut TestAppContext) {
        let (hub, _engine, wakes) = cx.update(fake_app);
        let (_root, cx) = cx.add_window_view(RootView::new);
        cx.update(|_, cx| hub.deliver_next(&wakes, cx));
        cx.run_until_parked();
        click("toggle-Temperature", cx);
        click("toggle-Power", cx);
        let mode =
            |cx: &mut gpui::VisualTestContext| cx.update(|_, cx| cx.global::<AppConfig>().cpu.mode);
        assert!(cx.debug_bounds("toggle-Separate charts").is_none());

        click("toggle-Per core", cx);
        assert_eq!(mode(cx), CpuChartMode::PerCore);
        assert!(cx.debug_bounds("core-charts").is_none());

        click("toggle-Separate charts", cx);
        assert_eq!(mode(cx), CpuChartMode::CoreCharts);
        let charts = cx.debug_bounds("core-charts").unwrap();
        assert!(charts.size.height >= CoreCharts::min_height(8, charts.size.width));
        assert!(cx.debug_bounds("toggle-Dots").is_none(), "of no use here");

        click("toggle-Per core", cx);
        assert_eq!(mode(cx), CpuChartMode::Overall);
        assert!(cx.debug_bounds("core-charts").is_none());
    }

    #[gpui::test]
    fn a_click_on_the_chart_offers_its_modes(cx: &mut TestAppContext) {
        let (hub, _engine, wakes) = cx.update(fake_app);
        cx.update(|cx| AppConfig::update(cx, |app| app.appearance.reduced_motion = true));
        let (_root, cx) = cx.add_window_view(RootView::new);
        cx.update(|_, cx| hub.deliver_next(&wakes, cx));
        cx.run_until_parked();
        for (choice, mode) in [
            ("choice-Separate charts", CpuChartMode::CoreCharts),
            ("choice-Per core", CpuChartMode::PerCore),
            ("choice-Overall", CpuChartMode::Overall),
        ] {
            click("CpuChart", cx);
            click(choice, cx);
            assert_eq!(cx.update(|_, cx| cx.global::<AppConfig>().cpu.mode), mode);
            assert!(cx.debug_bounds(choice).is_none(), "the menu closed");
        }
    }

    #[test]
    fn core_bars_height_follows_the_rows() {
        let wide = px(800.);
        assert_eq!(CoreBars::height(0, wide), px(0.));
        assert_eq!(CoreBars::height(4, wide), px(30.));
        assert_eq!(CoreBars::height(5, wide), px(72.));
        assert_eq!(CoreBars::height(16, wide), px(156.));
        assert_eq!(CoreBars::height(4, px(280.)), px(72.));
        assert_eq!(CoreBars::height(2, px(100.)), px(72.));
    }

    #[gpui::test]
    fn the_hardware_tab_shows_cpu_details(cx: &mut TestAppContext) {
        let (hub, _engine, wakes) = cx.update(fake_app);
        let (_root, cx) = cx.add_window_view(RootView::new);
        cx.update(|_, cx| hub.deliver_next(&wakes, cx));
        cx.run_until_parked();
        assert!(cx.debug_bounds("cpu-hardware").is_none());
        cx.update(|_, cx| AppConfig::update(cx, |app| app.cpu.tab = CpuTab::Hardware));
        cx.run_until_parked();
        assert!(cx.debug_bounds("cpu-hardware").is_some());
    }
}
