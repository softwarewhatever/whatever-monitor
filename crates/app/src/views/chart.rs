use std::{marker::PhantomData, sync::Arc};

use gpui::{
    App, Context, Div, Hsla, IntoElement, Pixels, Render, SharedString, Size, Subscription, Window,
    div, prelude::*, px,
};
use monitor_core::{CpuHistory, Lines, Metric, Recordable, SensorSamples, Timestamp};
use monitor_design::{
    ChartClass, ChartStyle, Choice, ClickMenu, Grid, Icon, Series, Sparkline, TabularNumbers,
    Theme, Track, TypeScaleExt, corner, series_color, type_scale,
};

use super::{amount, page::adaptive, plot};
use crate::{
    config::{AppConfig, ChartConfig, Sensor},
    format,
    hub::{ChartClock, Hub, TopicSubscription},
    selection::Selection,
};

/// Room for the grid's labels and a readable line.
pub const MIN_CHART_HEIGHT: Pixels = px(120.);

/// Keeps the drawing out of the rounded corners, which GPUI does not clip to.
pub const PADDING: Pixels = px(12.);
const SMALL_PADDING: Pixels = px(6.);

/// The recent past of one thing, wherever it was measured.
pub struct Measured {
    /// Lines of the same one get their samples together.
    pub track: SharedString,
    pub samples: Arc<[Option<f32>]>,
    /// How many samples were ever added.
    pub end: u64,
    /// From one sample to the next.
    pub seconds: usize,
    pub clock: ChartClock,
}

impl Measured {
    pub fn latest(&self) -> Option<f32> {
        *self.samples.last()?
    }

    /// As if it was measured only every so many seconds, to share a chart with what is.
    pub fn every(self, seconds: usize) -> Self {
        self.gathered(seconds, |samples| *samples.last()?)
    }

    /// Like [`Self::every`], but with the lowest sample of each stretch, so that none is missed.
    pub fn lowest_every(self, seconds: usize) -> Self {
        self.gathered(seconds, |samples| {
            samples.iter().flatten().copied().reduce(f32::min)
        })
    }

    /// `pick` makes one sample of those that each new one stands for.
    fn gathered(self, seconds: usize, pick: fn(&[Option<f32>]) -> Option<f32>) -> Self {
        if seconds <= self.seconds {
            return self;
        }
        let (own, wanted) = (self.seconds as u64, seconds as u64);
        let end = self.end * own / wanted;
        let first = self.end - self.samples.len() as u64;
        let samples = (1..=end).filter_map(|slot| {
            let count = |slot: u64| (slot * wanted).div_ceil(own);
            let last = count(slot).checked_sub(first + 1)? as usize;
            let start = count(slot - 1).saturating_sub(first) as usize;
            Some(pick(&self.samples[start..=last]))
        });
        Self {
            samples: samples.collect(),
            track: self.track,
            end,
            seconds,
            clock: self.clock,
        }
    }
}

/// What the values of a chart are. In the chart they always go from 0 to 100.
#[derive(Clone)]
pub enum ValueAxis {
    /// As they are, with this unit.
    Unit(&'static str),
    /// Relative to this many bytes per second.
    Speed { top: u64 },
    /// Relative to this much of anything else, in the unit of a metric's name.
    Amount {
        top: f64,
        unit: Option<SharedString>,
        /// Whether it is so much each second.
        rate: bool,
    },
}

impl ValueAxis {
    pub const PERCENT: Self = Self::Unit("%");
    /// What is hotter than 100 °C stays at the top.
    pub const CELSIUS: Self = Self::Unit(" °C");

    /// What was measured where the chart is this high, in full.
    pub fn reading(&self, value: f32) -> SharedString {
        match self {
            Self::Unit("%") => format::percent(Some(value), 1),
            Self::Unit(unit) => format!("{value:.0}{unit}").into(),
            Self::Speed { top } => {
                format::bytes_per_second((*top as f64 * f64::from(value) / 100.) as u64)
            }
            Self::Amount { top, unit, rate } => {
                let value = top * f64::from(value) / 100.;
                match rate {
                    true => amount::per_second(value, unit.as_deref()).into(),
                    false => amount::long(value, unit.as_deref()).into(),
                }
            }
        }
    }

    pub fn label(&self, value: usize) -> SharedString {
        match self {
            Self::Unit(unit) => format!("{value}{unit}").into(),
            Self::Speed { top } => {
                let speed = u128::from(*top) * value as u128 / 100;
                format!("{}/s", format::round_bytes(speed as u64)).into()
            }
            Self::Amount { top, unit, .. } => {
                amount::short(top * value as f64 / 100., unit.as_deref()).into()
            }
        }
    }
}

/// What the values and the samples of a chart stand for.
#[derive(Clone)]
pub struct Axes {
    pub values: ValueAxis,
    /// Of what is [beside](Series::beside) the main lines.
    pub right: Option<ValueAxis>,
    /// From one sample to the next.
    pub seconds: usize,
    pub clock: ChartClock,
}

impl Axes {
    /// With a sample every `seconds`, unless they are long charts.
    pub fn new(values: ValueAxis, seconds: usize, clock: ChartClock) -> Self {
        Self {
            values,
            right: None,
            seconds: clock.seconds(seconds),
            clock,
        }
    }

    /// Samples between the vertical lines.
    pub fn every(&self) -> usize {
        amount::samples_between_ages(self.seconds)
    }

    /// When something was, by how many samples ago: "17:26 · 17 min ago", or a stretch of time, such
    /// as "14:06–14:12", if a sample is the average of one. In the past, that is before the moment
    /// shown.
    pub fn time_label(&self) -> impl Fn(usize) -> SharedString + use<> {
        let (seconds, clock) = (self.seconds, self.clock);
        move |samples| time_label(clock, seconds, samples)
    }
}

fn time_label(clock: ChartClock, seconds: usize, samples: usize) -> SharedString {
    let with_seconds = !seconds.is_multiple_of(60);
    let millis = seconds as u64 * 1000;
    let time = match clock.slot {
        None => {
            let time = clock.latest.0.saturating_sub(samples as u64 * millis);
            format::time_of_day(Timestamp(time), with_seconds)
        }
        Some(_) => {
            let slot = (clock.latest.0 / millis).saturating_sub(samples as u64);
            let start = format::time_of_day(Timestamp(slot * millis), with_seconds);
            // The latest one is not over yet.
            let end = ((slot + 1) * millis).min(clock.latest.0);
            let end = format::time_of_day(Timestamp(end), with_seconds);
            // A minute is one time of day, and so is what has just begun.
            if seconds == 60 || start == end {
                start
            } else {
                format!("{start}–{end}").into()
            }
        }
    };
    if samples == 0 {
        return time;
    }
    let word = if clock.is_live { "ago" } else { "before" };
    format!("{time} · {} {word}", amount::age(samples * seconds)).into()
}

/// How a metric looks in a chart.
pub trait Plotted: Metric {
    fn label(self) -> &'static str;

    /// Of its [`series_color`]. Two metrics may share one only if they are never measured together.
    fn color_slot(self) -> usize;
}

/// The main chart of a page. A click on it offers everything it can show, to see one thing or
/// several together. Implement this and show a [`MetricChart`]: the rest works by itself.
pub trait PageChart: 'static {
    /// Unique, also for tests.
    const NAME: &'static str;
    type Snapshot: Recordable;
    type Metric: Plotted;
    /// What the sidebar shows, whatever is chosen for the page: the first thing to know about it.
    const BASE: &'static [Self::Metric];

    fn config(app: &AppConfig) -> (ChartConfig, Selection<Self::Metric>);

    fn selection(app: &mut AppConfig) -> &mut Selection<Self::Metric>;

    /// The history of each metric, and how many samples were ever added to it.
    fn lines<'a>(
        snapshot: &'a Self::Snapshot,
        app: &AppConfig,
    ) -> Option<(&'a Lines<Self::Metric>, u64)>;

    fn style(app: &mut AppConfig) -> &mut ChartStyle;

    /// What the percentages are of, if they are not shown as such.
    fn values(_: &Self::Snapshot, _: &AppConfig) -> ValueAxis {
        ValueAxis::PERCENT
    }

    /// What sensors of the same thing measured, if it can be in this chart too.
    fn sensors(_: &Self::Snapshot, _: &AppConfig) -> Vec<Beside> {
        Vec::new()
    }

    /// The one that is.
    fn beside(_: &AppConfig) -> Option<Sensor> {
        None
    }

    fn set_beside(_: &mut AppConfig, _: Sensor, _: bool) {}

    /// The latest value of a metric, for the legend.
    fn reading(snapshot: &Self::Snapshot, app: &AppConfig, metric: Self::Metric) -> SharedString {
        let lines = Self::lines(snapshot, app);
        format::percent(lines.and_then(|(lines, _)| lines.latest(metric)), 0)
    }

    /// The one value that the sidebar shows next to the chart.
    fn summary(snapshot: &Self::Snapshot, app: &AppConfig) -> SharedString {
        Self::reading(snapshot, app, Self::BASE[0])
    }
}

/// The view of a [`PageChart`]. It is redrawn on every frame while it slides, so cache it, at least
/// [`MetricChart::min_height`] tall.
pub struct MetricChart<C: PageChart> {
    snapshot: TopicSubscription<C::Snapshot>,
    _config: Subscription,
    chart: PhantomData<C>,
}

impl<C: PageChart> MetricChart<C> {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            snapshot: cx.global::<Hub>().clone().subscribe(cx),
            _config: cx.observe_global::<AppConfig>(|_, cx| cx.notify()),
            chart: PhantomData,
        }
    }

    pub fn min_height(app: &AppConfig, width: Pixels) -> Pixels {
        let (_, selection) = C::config(app);
        let count = selection.iter().count() + usize::from(C::beside(app).is_some());
        MIN_CHART_HEIGHT + Legend::height(count, width) + Legend::GAP
    }

    fn content(&mut self, size: Size<Pixels>, cx: &mut Context<Self>) -> ClickMenu {
        let snapshot = self.snapshot.latest(cx);
        // An average is not what it is now.
        let plain = self.snapshot.plain(cx);
        let clock = self.snapshot.clock(cx);
        let app = cx.global::<AppConfig>();
        let (config, selection) = C::config(app);
        let lines = snapshot
            .as_ref()
            .and_then(|snapshot| C::lines(snapshot, app));
        let values = snapshot
            .as_ref()
            .map_or(ValueAxis::PERCENT, |snapshot| C::values(snapshot, app));

        // Alone, a line needs no color of its own and follows the theme.
        let is_alone = selection.iter().count() == 1;
        let color = |metric: C::Metric| {
            if is_alone {
                Theme::of(cx).primary
            } else {
                series_color(metric.color_slot(), cx)
            }
        };
        let used = selection.iter().map(Plotted::color_slot);
        let beside_color = Beside::color(used.filter(|_| !is_alone), cx);
        let mut sensors = snapshot
            .as_ref()
            .map_or_else(Vec::new, |it| C::sensors(it, app));
        sensors.retain(Beside::is_known);
        let chosen = C::beside(app);
        let beside = sensors.iter().find(|it| Some(it.sensor) == chosen);
        let (beside_line, right) = beside.map(|it| it.plot(beside_color)).unzip();
        let series = lines.map(|(lines, end)| {
            let line = |metric| {
                let samples = lines.get(metric)?.clone();
                let line = if is_alone {
                    Series::area(samples, color(metric))
                } else {
                    Series::line(samples, color(metric))
                };
                let values = values.clone();
                Some(line.named(metric.label(), move |value| values.reading(value)))
            };
            let series = selection.iter().filter_map(line).chain(beside_line);
            (series.collect(), end)
        });
        let named = selection.iter().map(|metric| {
            let latest = plain.as_ref().map(|it| C::reading(it, app, metric));
            (
                metric.label().into(),
                format::or_dash(latest),
                color(metric),
            )
        });
        let named = named.chain(beside.map(|it| it.legend(beside_color)));
        let legend = Legend::render(named.collect(), size.width, cx)
            // Says that there is more to choose from.
            .child(
                Icon::new("chevron-down")
                    .size(Legend::ICON_SIZE)
                    .color(Theme::of(cx).on_secondary_container),
            );
        // What is selected can always be turned off, even if this machine does not report it.
        let is_offered = |metric: &C::Metric| {
            selection.contains(*metric)
                || lines.is_some_and(|(lines, _)| lines.get(*metric).is_some())
        };
        let choices = C::Metric::ALL
            .iter()
            .copied()
            .filter(is_offered)
            .map(|metric| {
                let selected = selection.contains(metric);
                Choice::toggle(metric.label(), selected, move |cx| {
                    AppConfig::update(cx, |app| C::selection(app).toggle(metric));
                })
                .color(Some(if selected {
                    color(metric)
                } else {
                    series_color(metric.color_slot(), cx)
                }))
            });
        let choices = choices.chain(sensors.iter().map(|it| {
            let is_shown = Some(it.sensor) == chosen;
            it.choice(is_shown, beside_color, C::set_beside)
        }));
        let axes = Axes {
            right,
            ..Axes::new(values, 1, clock)
        };
        let style = ChartClass::Values.resolve(config.style);
        ClickMenu::new(
            C::NAME,
            history_chart(series, Some(legend), config, axes, style, cx),
            choices,
        )
        .styles(ChartClass::Values, style, |style, cx| {
            AppConfig::update(cx, |app| *C::style(app) = style);
        })
    }
}

pub const TEMPERATURE: &str = "Temperature";

/// What a sensor measured, to be in a chart of something else, with the axis at the right.
pub struct Beside {
    pub sensor: Sensor,
    pub label: &'static str,
    pub samples: SensorSamples,
    pub current: Option<f32>,
}

impl Beside {
    pub fn temperature(samples: &SensorSamples, current: Option<f32>) -> Self {
        Self {
            sensor: Sensor::Temperature,
            label: TEMPERATURE,
            samples: samples.clone(),
            current,
        }
    }

    pub fn power(label: &'static str, samples: &SensorSamples, current: Option<f32>) -> Self {
        Self {
            sensor: Sensor::Power,
            label,
            samples: samples.clone(),
            current,
        }
    }

    /// Whether there is such a sensor, as far as this moment tells.
    pub fn is_known(&self) -> bool {
        self.current.is_some() || self.samples.is_known()
    }

    /// Of its line. `used` has the slots of the other lines, and is empty if there is one that
    /// follows the theme: then this does too.
    pub fn color(used: impl Iterator<Item = usize>, cx: &App) -> Hsla {
        let used: Vec<_> = used.collect();
        if used.is_empty() {
            return Theme::of(cx).tertiary;
        }
        let free = [1, 7, 6, 5, 4, 3, 2, 0]
            .into_iter()
            .find(|slot| !used.contains(slot));
        series_color(free.unwrap_or(1), cx)
    }

    /// The line, and its axis.
    pub fn plot(&self, color: Hsla) -> (Series, ValueAxis) {
        let samples = &self.samples.samples;
        let (samples, axis) = match self.sensor {
            Sensor::Temperature => (samples.clone(), ValueAxis::CELSIUS),
            Sensor::Power => {
                let top = amount::nice_top(plot::peak(samples), Some("W"));
                let axis = ValueAxis::Amount {
                    top,
                    unit: Some("W".into()),
                    rate: false,
                };
                (plot::relative_to(top, samples), axis)
            }
        };
        let values = axis.clone();
        let series = Series::line(samples, color)
            .named(self.label, move |value| values.reading(value))
            .beside();
        (series, axis)
    }

    pub fn legend(&self, color: Hsla) -> (SharedString, SharedString, Hsla) {
        let current = match self.sensor {
            Sensor::Temperature => format::celsius(self.current),
            Sensor::Power => format::watts(self.current),
        };
        (self.label.into(), current, color)
    }

    /// Puts it in the chart that is clicked, or takes it out again.
    pub fn choice(
        &self,
        is_shown: bool,
        color: Hsla,
        set: impl Fn(&mut AppConfig, Sensor, bool) + 'static,
    ) -> Choice {
        let sensor = self.sensor;
        Choice::toggle(self.label, is_shown, move |cx| {
            AppConfig::update(cx, |app| set(app, sensor, !is_shown));
        })
        .color(Some(color))
    }
}

impl<C: PageChart> Render for MetricChart<C> {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        super::testing::count_render(C::NAME);
        adaptive(cx, Self::content)
    }
}

/// Names the lines of a chart, with their latest values.
pub struct Legend;

impl Legend {
    /// Fits "Shared memory 100%".
    const MIN_COLUMN_WIDTH: Pixels = px(144.);
    pub const LINE_HEIGHT: Pixels = px(16.);
    const LINE_GAP: Pixels = px(4.);
    /// Between it and the lines.
    pub const GAP: Pixels = px(8.);
    const ICON_SIZE: Pixels = px(16.);

    /// `width` is that of the whole chart.
    fn columns(count: usize, width: Pixels) -> usize {
        let available = width - PADDING * 2. - Self::ICON_SIZE;
        ((available / Self::MIN_COLUMN_WIDTH) as usize).clamp(1, count.max(1))
    }

    pub fn height(count: usize, width: Pixels) -> Pixels {
        let rows = count.div_ceil(Self::columns(count, width));
        Self::LINE_HEIGHT * rows as f32 + Self::LINE_GAP * rows.saturating_sub(1) as f32
    }

    /// How many of `count` lines it can name without taking more than half of a chart.
    pub fn fitting(count: usize, size: Size<Pixels>) -> usize {
        let line = Self::LINE_HEIGHT + Self::LINE_GAP;
        let rows = ((size.height / 2. + Self::LINE_GAP) / line).max(1.) as usize;
        count.min(rows * Self::columns(count, size.width))
    }

    pub fn render(lines: Vec<(SharedString, SharedString, Hsla)>, width: Pixels, cx: &App) -> Div {
        let text = Theme::of(cx).on_secondary_container;
        let count = lines.len();
        div()
            .flex_none()
            .flex()
            .h(Self::height(count, width))
            .type_style(type_scale::BODY_SMALL)
            .text_color(text)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .grid()
                    .grid_cols(Self::columns(count, width) as u16)
                    .gap_y(Self::LINE_GAP)
                    .children(lines.into_iter().map(|(label, latest, color)| {
                        div()
                            .h(Self::LINE_HEIGHT)
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(div().flex_none().size_2().rounded_full().bg(color))
                            .child(div().min_w_0().truncate().child(label))
                            .child(div().flex_none().tabular_numbers().child(latest))
                    })),
            )
    }
}

/// The latest samples, from 0 to 100. `series` holds the lines and how many samples were ever added to
/// them; without it, the chart is empty.
///
/// It is redrawn on every frame while it slides, so give it a cached view of its own.
pub fn history_chart(
    series: Option<(Vec<Series>, u64)>,
    legend: Option<Div>,
    config: ChartConfig,
    axes: Axes,
    style: ChartStyle,
    cx: &App,
) -> Div {
    let track = series.map(|(series, end)| Track::new("lines", series, end));
    overlaid_chart(track.into_iter().collect(), legend, config, axes, style, cx)
}

/// Like [`history_chart`], for lines that come from several collectors. Without any track, it is
/// empty. `style` is one that the chart has: see [`ChartClass::resolve`].
pub fn overlaid_chart(
    tracks: Vec<Track>,
    legend: Option<Div>,
    config: ChartConfig,
    axes: Axes,
    style: ChartStyle,
    cx: &App,
) -> Div {
    let scheme = Theme::of(cx);
    let time_label = axes.time_label();
    let grid = config.grid.then(|| {
        let every = axes.every();
        let Axes {
            values,
            right,
            seconds,
            ..
        } = axes;
        let age = move |samples| amount::age(samples * seconds);
        let grid = Grid::new(scheme.on_secondary_container, every, age);
        let grid = grid.values(move |value| values.label(value));
        match right {
            Some(right) => grid.right_values(move |value| right.label(value)),
            None => grid,
        }
    });
    div()
        .size_full()
        .p(PADDING)
        .rounded(corner::L)
        .bg(scheme.secondary_container)
        .flex()
        .flex_col()
        .gap(Legend::GAP)
        .children(legend)
        .child(div().flex_1().min_h_0().when(!tracks.is_empty(), |chart| {
            chart.child(
                Sparkline::new("history", tracks, CpuHistory::LEN)
                    .style(style)
                    .dots(config.dots)
                    .grid(grid)
                    .readout(time_label),
            )
        }))
}

/// Like [`history_chart`], for one of many side by side. `index` tells them apart. It never has dots:
/// this small, they would touch.
pub fn small_history_chart(
    index: u32,
    series: Series,
    end: u64,
    config: ChartConfig,
    axes: &Axes,
    cx: &App,
) -> Div {
    let scheme = Theme::of(cx);
    // Half as many lines as a large chart has.
    let every = axes.every() * 2;
    let grid = config
        .grid
        .then(|| Grid::unlabeled(scheme.on_secondary_container, every));
    div()
        .size_full()
        .p(SMALL_PADDING)
        .rounded(corner::S)
        .bg(scheme.secondary_container)
        .child(
            Sparkline::new(
                ("history", index),
                [Track::new("line", [series], end)],
                CpuHistory::LEN,
            )
            .style(ChartClass::Values.resolve(config.style))
            .grid(grid)
            .readout(axes.time_label()),
        )
}

#[cfg(test)]
mod tests {
    use gpui::{Modifiers, TestAppContext, VisualTestContext, point};
    use monitor_core::GpuMetric::{self, Render, Usage, VideoDecode};

    use super::*;
    use crate::{
        layout::Page,
        views::{
            RootView,
            testing::{click, fake_app},
        },
    };

    fn shown(cx: &mut VisualTestContext) -> Vec<GpuMetric> {
        cx.update(|_, cx| cx.global::<AppConfig>().gpu.metrics.iter().collect())
    }

    #[gpui::test]
    fn a_click_on_the_chart_chooses_what_it_shows(cx: &mut TestAppContext) {
        let (hub, _engine, wakes) = cx.update(fake_app);
        cx.update(|cx| {
            AppConfig::update(cx, |app| {
                app.appearance.reduced_motion = true;
                app.layout.show_alone(Page::Gpu);
            });
        });
        let (_root, cx) = cx.add_window_view(RootView::new);
        cx.update(|_, cx| hub.deliver_next(&wakes, cx));
        cx.run_until_parked();
        assert!(cx.debug_bounds("choice-3D").is_none());

        click("GpuChart", cx);
        assert!(cx.debug_bounds("choice-Usage").is_some());
        assert!(cx.debug_bounds("choice-Copy").is_none(), "never measured");
        click("choice-3D", cx);
        assert_eq!(shown(cx), [Usage, Render]);
        click("choice-Video decode", cx);
        assert_eq!(shown(cx), [Usage, Render, VideoDecode], "it stayed open");

        // The checkbox, at the end of the line, does the same as the rest of it.
        let line = cx.debug_bounds("choice-3D").unwrap();
        let checkbox = point(line.right() - px(20.), line.center().y);
        cx.simulate_click(checkbox, Modifiers::default());
        cx.run_until_parked();
        assert_eq!(shown(cx), [Usage, VideoDecode]);

        click("choice-Usage", cx);
        click("choice-Video decode", cx);
        assert_eq!(shown(cx), [VideoDecode], "the last one stays");
        assert!(cx.debug_bounds("choice-Usage").is_some(), "still open");
    }

    #[gpui::test]
    fn the_lines_of_the_menu_do_not_touch(cx: &mut TestAppContext) {
        let (hub, _engine, wakes) = cx.update(fake_app);
        cx.update(|cx| {
            AppConfig::update(cx, |app| {
                app.appearance.reduced_motion = true;
                app.layout.show_alone(Page::Gpu);
            });
        });
        let (_root, cx) = cx.add_window_view(RootView::new);
        cx.update(|_, cx| hub.deliver_next(&wakes, cx));
        cx.run_until_parked();
        click("GpuChart", cx);
        let usage = cx.debug_bounds("choice-Usage").unwrap();
        let render = cx.debug_bounds("choice-3D").unwrap();
        assert_eq!(render.top() - usage.bottom(), px(4.));

        // Between them, a click does nothing.
        cx.simulate_click(
            point(usage.center().x, usage.bottom() + px(2.)),
            Modifiers::default(),
        );
        cx.run_until_parked();
        assert_eq!(shown(cx), [Usage]);
        assert!(cx.debug_bounds("choice-Usage").is_some());
    }

    #[gpui::test]
    fn the_menu_goes_away_without_a_choice(cx: &mut TestAppContext) {
        let (hub, _engine, wakes) = cx.update(fake_app);
        cx.update(|cx| {
            AppConfig::update(cx, |app| {
                app.appearance.reduced_motion = true;
                app.layout.show_alone(Page::Gpu);
            });
        });
        let (_root, cx) = cx.add_window_view(RootView::new);
        cx.update(|_, cx| hub.deliver_next(&wakes, cx));
        cx.run_until_parked();
        let is_open = |cx: &mut VisualTestContext| cx.debug_bounds("choice-Usage").is_some();
        let corner = cx.debug_bounds("GpuChart").unwrap().origin + point(px(4.), px(4.));

        click("GpuChart", cx);
        assert!(is_open(cx));
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(!is_open(cx));

        // A click elsewhere on the chart closes it and does not open another.
        for expected in [true, false, true] {
            if expected {
                click("GpuChart", cx);
            } else {
                cx.simulate_click(corner, Modifiers::default());
                cx.run_until_parked();
            }
            assert_eq!(is_open(cx), expected);
        }
        assert_eq!(shown(cx), [Usage]);
    }

    #[test]
    fn the_time_under_the_pointer_is_a_moment_or_a_stretch() {
        // Any time zone has the same minutes and seconds as UTC, or half an hour more.
        let latest = Timestamp(1_800_000_000_000 + 125_000);
        let label = |slot: Option<u64>, seconds, is_live, samples| {
            let slot = slot.map(std::time::Duration::from_secs);
            let clock = ChartClock {
                latest,
                slot,
                is_live,
            };
            time_label(clock, seconds, samples).to_string()
        };
        let ends = |label: String, end: &str| assert!(label.ends_with(end), "{label}");
        ends(label(None, 1, true, 0), ":05");
        ends(label(None, 1, true, 5), ":00 · 5 s ago");
        ends(label(None, 5, false, 12), ":05 · 1 min before");
        // A minute is a moment.
        assert!(!label(Some(60), 60, true, 17).contains('–'));
        ends(label(Some(60), 60, true, 17), " · 17 min ago");
        let stretch = label(Some(360), 360, true, 10);
        assert!(
            stretch.contains('–') && stretch.ends_with(" · 1 h ago"),
            "{stretch}"
        );
        // The current one ends now.
        ends(label(Some(15), 15, true, 0), ":05");
    }

    #[test]
    fn metrics_shown_together_have_different_colors() {
        fn assert_distinct<M: Plotted>(together: impl Fn(M) -> bool) {
            let slots = M::ALL.iter().filter(|metric| together(**metric));
            let mut slots: Vec<_> = slots.map(|metric| metric.color_slot()).collect();
            let count = slots.len();
            slots.sort_unstable();
            slots.dedup();
            assert_eq!(slots.len(), count);
            assert!(slots.iter().all(|slot| *slot < 8));
        }
        assert_distinct::<monitor_core::MemoryMetric>(|_| true);
        assert_distinct::<monitor_core::DiskMetric>(|_| true);
        assert_distinct::<monitor_core::NetworkMetric>(|_| true);
        assert_distinct::<GpuMetric>(|metric| metric != GpuMetric::Video);
    }

    #[test]
    fn speeds_are_labeled_with_round_numbers() {
        let labels = |top| [0, 25, 50, 100].map(|value| ValueAxis::Speed { top }.label(value));
        assert_eq!(
            labels(16 << 10),
            ["0 KiB/s", "4 KiB/s", "8 KiB/s", "16 KiB/s"]
        );
        assert_eq!(
            labels(2 << 20),
            ["0 KiB/s", "512 KiB/s", "1 MiB/s", "2 MiB/s"]
        );
        assert_eq!(ValueAxis::Unit("%").label(50), "50%");
    }

    #[test]
    fn a_line_can_join_one_that_is_measured_less_often() {
        let line = |end: u64| {
            let first = end.saturating_sub(60) + 1;
            Measured {
                track: "line".into(),
                samples: (first..=end).map(|sample| Some(sample as f32)).collect(),
                end,
                seconds: 5,
                clock: ChartClock::default(),
            }
        };
        let joined = line(7).every(15);
        assert_eq!((joined.end, joined.seconds), (2, 15));
        assert_eq!(*joined.samples, [Some(3.), Some(6.)]);
        // Each sample keeps its place while the next ones arrive.
        assert_eq!(line(8).every(15).samples, joined.samples);
        assert_eq!(line(9).every(15).latest(), Some(9.));
        let long = line(100).every(15);
        assert_eq!(long.samples.first(), Some(&Some(42.)));
        assert_eq!(long.latest(), Some(99.));
        assert_eq!(line(7).every(5).samples.len(), 7);
        // Also if one is no multiple of the other.
        assert_eq!(*line(5).every(7).samples, [Some(2.), Some(3.), Some(5.)]);
        assert!(line(0).every(60).samples.is_empty());

        // The 4 may be when something was down, so it must not be lost.
        let lowest = line(5).lowest_every(7);
        assert_eq!(*lowest.samples, [Some(1.), Some(3.), Some(4.)]);
    }

    #[test]
    fn the_legend_takes_the_lines_it_needs() {
        assert_eq!(Legend::height(1, px(270.)), px(16.));
        assert_eq!(Legend::height(3, px(270.)), px(56.));
        assert_eq!(Legend::height(3, px(800.)), px(16.));
        assert_eq!(Legend::height(8, px(800.)), px(36.));
        let fitting = |width, height| Legend::fitting(8, gpui::size(px(width), px(height)));
        assert_eq!(fitting(270., 116.), 3);
        assert_eq!(fitting(270., 10.), 1);
        assert_eq!(fitting(800., 116.), 8);
    }
}
