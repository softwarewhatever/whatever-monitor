//! How the metrics of a source are charted, wherever that is: on the page of the sources, on the board
//! or in the sidebar.

use std::{cmp::Reverse, sync::Arc};

use gpui::{
    AnyElement, App, Context, Div, ElementId, Hsla, IntoElement, Pixels, Render, SharedString,
    Size, Subscription, Window, div, prelude::*, px,
};
use monitor_core::{
    ExternalSourcesSnapshot, MetricKind, Recordable, SOURCE_HISTORY_LEN, SourceHealth,
    SourceMetric, SourceReading, SourceWidget, WidgetKind, humanize_metric_name, split_metric_unit,
    synthesize_auto_widgets,
};
use monitor_design::{
    Series, Sparkline, TabularNumbers, Theme, Track, TypeScaleExt, corner, series_color, type_scale,
};

use super::{
    amount,
    chart::{Axes, Legend, Measured, PADDING, ValueAxis, overlaid_chart},
    page::adaptive,
    sidebar::Summary,
};
use crate::{
    config::{AppConfig, ChartConfig, SourcesConfig},
    format,
    hub::{Hub, TopicSubscription},
    time_machine::TimeMachine,
};

/// More lines than there are colors could not be told apart.
const MAX_LINES: usize = 8;

/// The history of a metric, as it was measured: not from 0 to 100, unlike those of the machine.
/// `hub` is that of its machine.
pub fn measured(source: &SourceReading, metric: &SourceMetric, hub: &Hub, cx: &App) -> Measured {
    let in_past = TimeMachine::global(cx).read(cx).moment().is_some();
    // Recordings are as far apart as they are made, whatever the interval, and the history of a remote
    // machine is made up of what it sent.
    let seconds = if in_past || hub.is_read_only() {
        ExternalSourcesSnapshot::RECORD_EVERY.as_secs() as usize
    } else {
        source.interval_secs as usize
    };
    Measured {
        track: format!("{} {}", source.id, metric.series_key()).into(),
        samples: metric.history.clone(),
        end: metric.history_end,
        seconds: seconds.max(1),
    }
}

/// What a line is of.
#[derive(Clone, Copy)]
pub struct Named<'a> {
    pub source: &'a str,
    pub metric: &'a str,
    pub labels: &'a [(String, String)],
}

impl<'a> Named<'a> {
    /// Tells it from everything else of its source, such as "HTTP Requests · 2xx".
    pub fn full(self) -> String {
        let labels = self.labels.iter().map(|(_, value)| value);
        std::iter::once(self.title())
            .chain(labels.map(|value| humanize_metric_name(value)))
            .collect::<Vec<_>>()
            .join(" · ")
    }

    pub fn title(self) -> String {
        humanize_metric_name(split_metric_unit(self.metric).0)
    }

    fn label(self, key: &str) -> Option<&'a str> {
        let label = self.labels.iter().find(|(name, _)| name == key);
        label.map(|(_, value)| value.as_str())
    }
}

/// What tells each line of a chart from the others, for its legend: only what differs.
pub fn names(lines: &[Named]) -> Vec<String> {
    let differs = |of: fn(&Named) -> String| lines.iter().any(|line| of(line) != of(&lines[0]));
    let has_sources = differs(|line| line.source.to_owned());
    let has_metrics = differs(|line| line.metric.to_owned());
    lines
        .iter()
        .map(|line| {
            let differs = |key: &str| {
                lines.len() == 1 || lines.iter().any(|it| it.label(key) != line.label(key))
            };
            let labels = line.labels.iter().filter(|(key, _)| differs(key));
            let source = has_sources.then(|| line.source.to_owned());
            let parts: Vec<String> = source
                .into_iter()
                .chain(has_metrics.then(|| line.title()))
                .chain(labels.map(|(_, value)| humanize_metric_name(value)))
                .collect();
            if parts.is_empty() {
                line.title()
            } else {
                parts.join(" · ")
            }
        })
        .collect()
}

fn peak(samples: &[Option<f32>]) -> f64 {
    let known = samples.iter().flatten().filter(|sample| sample.is_finite());
    known.fold(0., |peak, sample| peak.max(f64::from(*sample)))
}

/// From 0 to 100, which is `top`.
fn relative_to(top: f64, samples: &[Option<f32>]) -> Arc<[Option<f32>]> {
    let relative = |sample: &f32| (f64::from(*sample) / top * 100.).clamp(0., 100.) as f32;
    let samples = samples.iter();
    samples.map(|it| it.as_ref().map(relative)).collect()
}

/// How far up each line goes in the chart they share, and what its axis says.
///
/// Lines of one metric are always on one scale, to be compared. `is_mixed` says that they are not. They
/// may then have nothing in common, so if one would be too flat to see, each is relative to its own
/// peak.
fn tops(peaks: &[f64], is_mixed: bool, unit: Option<SharedString>) -> (Vec<f64>, ValueAxis) {
    let known = || peaks.iter().copied().filter(|peak| *peak > 0.);
    let highest = known().fold(0., f64::max);
    let lowest = known().fold(f64::INFINITY, f64::min);
    if is_mixed && highest > lowest * 10. {
        let own = peaks
            .iter()
            .map(|it| amount::nice_top(*it, unit.as_deref()));
        return (own.collect(), ValueAxis::Unit("%"));
    }
    let top = amount::nice_top(highest, unit.as_deref());
    (vec![top; peaks.len()], ValueAxis::Amount { top, unit })
}

/// What `overlaid_chart` needs to show lines that are not from 0 to 100. See [`tops`].
pub fn plot(
    lines: Vec<(Measured, Hsla)>,
    is_mixed: bool,
    unit: Option<SharedString>,
) -> (Vec<Track>, Axes) {
    let seconds = lines.iter().map(|(line, _)| line.seconds).max();
    let seconds = seconds.unwrap_or(1);
    let peaks: Vec<_> = lines.iter().map(|(it, _)| peak(&it.samples)).collect();
    let (tops, values) = tops(&peaks, is_mixed, unit);
    let is_alone = lines.len() == 1;
    let tracks = lines.into_iter().zip(tops).map(|((line, color), top)| {
        let line = line.every(seconds);
        let samples = relative_to(top, &line.samples);
        let series = if is_alone {
            Series::area(samples, color)
        } else {
            Series::line(samples, color)
        };
        Track::new(line.track, [series], line.end)
    });
    let axes = Axes {
        values,
        every: amount::samples_between_ages(seconds),
        seconds,
        age: amount::age,
    };
    (tracks.collect(), axes)
}

/// The metrics that a widget is about.
pub fn matching<'a>(reading: &'a SourceReading, widget: &SourceWidget) -> Vec<&'a SourceMetric> {
    let is_chosen = |metric: &&SourceMetric| {
        let key = metric.series_key();
        let mut chosen = widget.metrics.iter();
        chosen.any(|name| *name == metric.name || *name == key)
    };
    reading.metrics.iter().filter(is_chosen).collect()
}

/// Only the history of a metric, relative to its own peak.
pub fn sparkline(
    id: impl Into<ElementId>,
    metric: &SourceMetric,
    unit: Option<&str>,
    cx: &App,
) -> Sparkline {
    let top = amount::nice_top(peak(&metric.history), unit);
    let samples = relative_to(top, &metric.history);
    let series = Series::small_area(samples, Theme::of(cx).primary);
    let track = Track::new("line", [series], metric.history_end);
    Sparkline::new(id, [track], SOURCE_HISTORY_LEN)
}

/// `names`, for metrics of the same source.
pub fn metric_names(metrics: &[&SourceMetric]) -> Vec<String> {
    let named = metrics.iter().map(|metric| Named {
        source: "",
        metric: &metric.name,
        labels: &metric.labels,
    });
    names(&named.collect::<Vec<_>>())
}

/// The lines of one chart, each with its name. If there are too many, those that peaked highest.
fn lines<'a>(metrics: &[&'a SourceMetric]) -> Vec<(&'a SourceMetric, String)> {
    let names = metric_names(metrics);
    let mut lines: Vec<_> = metrics.iter().copied().zip(names).collect();
    if lines.len() > MAX_LINES {
        lines.sort_by_key(|(metric, _)| Reverse(peak(&metric.history).to_bits()));
        lines.truncate(MAX_LINES);
    }
    lines
}

fn is_mixed(metrics: &[&SourceMetric]) -> bool {
    metrics.iter().any(|metric| metric.name != metrics[0].name)
}

/// What the sidebar shows: the first chart of the source chosen on the page.
pub fn summary(snapshot: &ExternalSourcesSnapshot, app: &AppConfig) -> Summary {
    let is_on = |source: &&SourceReading| source.health != SourceHealth::Disabled;
    let mut sources = snapshot.sources.iter().filter(is_on);
    let is_chosen = |source: &&SourceReading| Some(&source.id) == app.sources.selected.as_ref();
    let found = sources.clone().find(is_chosen).or_else(|| sources.next());
    let Some(source) = found else {
        return Summary {
            lines: Vec::new(),
            end: 0,
            reading: format::or_dash(None),
        };
    };
    let widgets = synthesize_auto_widgets(source);
    let first = widgets.iter().find(|it| it.kind == WidgetKind::Chart);
    let metrics = first.map_or_else(Vec::new, |widget| matching(source, widget));
    let unit = first.and_then(|widget| widget.unit.as_deref());
    let metrics: Vec<_> = lines(&metrics).into_iter().map(|(it, _)| it).collect();
    let peaks: Vec<_> = metrics.iter().map(|it| peak(&it.history)).collect();
    let (tops, _) = tops(&peaks, false, None);
    let series = metrics.iter().zip(tops).enumerate();
    Summary {
        lines: series
            .map(|(slot, (metric, top))| (relative_to(top, &metric.history), slot))
            .collect(),
        end: metrics.iter().map(|it| it.history_end).max().unwrap_or(0),
        reading: match (&source.health, &metrics[..]) {
            (SourceHealth::Down { .. }, _) => "Down".into(),
            (_, []) => "Up".into(),
            (_, [metric]) => amount::of_metric(metric, unit).into(),
            // All together, like the speeds of the network.
            (_, all) if all.iter().all(|it| it.kind == MetricKind::Counter) => {
                let known = all.iter().filter_map(|it| it.rate).reduce(|a, b| a + b);
                format::or_dash(known.map(|rate| amount::per_second(rate, unit).into()))
            }
            // The sum of percentiles, for one, would mean nothing.
            (_, all) => {
                let highest = all.iter().filter_map(|it| it.value).reduce(f64::max);
                amount::known(highest, unit).into()
            }
        },
    }
}

/// A widget with a history. It is redrawn on every frame while it slides, so it is a view of its own.
/// Cache it, at least [`SourceCard::min_height`] tall.
pub struct SourceCard {
    source: String,
    widget: SourceWidget,
    index: usize,
    snapshot: TopicSubscription<ExternalSourcesSnapshot>,
    _config: Subscription,
}

impl SourceCard {
    /// The lines and their grid, without the texts above them.
    const PLOT_HEIGHT: Pixels = px(132.);
    const TITLE_HEIGHT: Pixels = px(20.);
    const DETAILS_HEIGHT: Pixels = px(16.);
    const VALUE_HEIGHT: Pixels = px(28.);
    const STAT_HEIGHT: Pixels = px(40.);
    const STAT_CHART_HEIGHT: Pixels = px(44.);
    /// For the buttons that appear there.
    pub const ACTIONS_WIDTH: Pixels = px(58.);

    /// `index` tells it from the other widgets of its source.
    pub fn new(source: String, index: usize, widget: SourceWidget, cx: &mut Context<Self>) -> Self {
        Self {
            source,
            widget,
            index,
            snapshot: cx.global::<Hub>().clone().subscribe(cx),
            _config: cx.observe_global::<AppConfig>(|_, cx| cx.notify()),
        }
    }

    pub fn is_of(&self, source: &str, index: usize, widget: &SourceWidget) -> bool {
        self.source == source && self.index == index && self.widget == *widget
    }

    pub fn has_history(kind: WidgetKind) -> bool {
        matches!(kind, WidgetKind::Chart | WidgetKind::Stat)
    }

    pub fn min_height(widget: &SourceWidget, metrics: &[&SourceMetric], width: Pixels) -> Pixels {
        if widget.kind == WidgetKind::Stat {
            return Self::TITLE_HEIGHT
                + Self::STAT_HEIGHT
                + Self::STAT_CHART_HEIGHT
                + Legend::GAP * 2.
                + PADDING * 2.;
        }
        let details = match details(metrics) {
            Some(_) => Self::DETAILS_HEIGHT,
            None => px(0.),
        };
        let values = match metrics.len() {
            0 | 1 => Self::VALUE_HEIGHT,
            count => Legend::height(count.min(MAX_LINES), width),
        };
        Self::TITLE_HEIGHT + details + values + Self::PLOT_HEIGHT + Legend::GAP * 2. + PADDING * 2.
    }

    fn content(&mut self, size: Size<Pixels>, cx: &mut Context<Self>) -> AnyElement {
        let snapshot = self.snapshot.latest(cx);
        let sources = snapshot.as_ref().map_or(&[][..], |it| &it.sources);
        let Some(source) = sources.iter().find(|source| source.id == self.source) else {
            return div().into_any_element();
        };
        let metrics = matching(source, &self.widget);
        let config = &cx.global::<AppConfig>().sources;
        match self.widget.kind {
            WidgetKind::Stat => self.stat(&metrics, config, cx),
            _ => self.chart(source, &metrics, config.chart, size.width, cx),
        }
        .into_any_element()
    }

    fn title(&self) -> Div {
        div()
            .h(Self::TITLE_HEIGHT)
            .pr(Self::ACTIONS_WIDTH)
            .type_style(type_scale::TITLE_SMALL)
            .truncate()
            .child(self.widget.title.clone())
    }

    /// The history of some metrics, each with its latest value.
    fn chart(
        &self,
        source: &SourceReading,
        metrics: &[&SourceMetric],
        config: ChartConfig,
        width: Pixels,
        cx: &App,
    ) -> Div {
        let scheme = Theme::of(cx);
        let unit = self.widget.unit.as_deref();
        let lines = lines(metrics);
        let is_alone = lines.len() == 1;
        let color = |slot: usize| {
            if is_alone {
                scheme.primary
            } else {
                series_color(slot, cx)
            }
        };
        let values = if let [(metric, _)] = &lines[..] {
            div()
                .h(Self::VALUE_HEIGHT)
                .type_emphasized(type_scale::TITLE_LARGE)
                .tabular_numbers()
                .text_color(scheme.primary)
                .child(amount::of_metric(metric, unit))
        } else {
            let legend = lines.iter().enumerate().map(|(slot, (metric, name))| {
                let latest = match metric.plot_value() {
                    Some(_) => amount::of_metric(metric, unit),
                    None => "–".to_owned(),
                };
                (name.clone().into(), latest.into(), color(slot))
            });
            Legend::render(legend.collect(), width, cx)
        };
        let heading = div()
            .flex_none()
            .flex()
            .flex_col()
            .text_color(scheme.on_secondary_container)
            .child(self.title())
            .children(details(metrics).map(|details| {
                div()
                    .h(Self::DETAILS_HEIGHT)
                    .type_style(type_scale::BODY_SMALL)
                    .truncate()
                    .child(details)
            }))
            .child(values.mt(Legend::GAP));
        let hub = cx.global::<Hub>();
        let lines = lines.iter().enumerate();
        let lines = lines
            .filter(|(_, (metric, _))| metric.has_history())
            .map(|(slot, (metric, _))| (measured(source, metric, hub, cx), color(slot)));
        let unit = self.widget.unit.clone().map(SharedString::from);
        let (tracks, axes) = plot(lines.collect(), is_mixed(metrics), unit);
        overlaid_chart(tracks, Some(heading), config, axes, cx)
            .debug_selector(|| format!("widget-chart-{}", self.index))
    }

    /// The latest value of one metric, over its history.
    fn stat(&self, metrics: &[&SourceMetric], config: &SourcesConfig, cx: &App) -> Div {
        let scheme = Theme::of(cx);
        let unit = self.widget.unit.as_deref();
        let metric = metrics.first();
        let value = metric.map(|metric| amount::of_metric(metric, unit).into());
        let history =
            metric.map(|metric| sparkline("history", metric, unit, cx).dots(config.chart.dots));
        div()
            .debug_selector(|| format!("widget-stat-{}", self.index))
            .size_full()
            .p(PADDING)
            .rounded(corner::L)
            .bg(scheme.surface_container_high)
            .flex()
            .flex_col()
            .gap(Legend::GAP)
            .child(
                self.title()
                    .flex_none()
                    .text_color(scheme.on_surface_variant),
            )
            .child(
                div()
                    .flex_none()
                    .h(Self::STAT_HEIGHT)
                    .type_emphasized(type_scale::HEADLINE_LARGE)
                    .tabular_numbers()
                    .text_color(scheme.primary)
                    .child(format::or_dash(value)),
            )
            .child(div().flex_1().min_h_0().children(history))
    }
}

/// What there is to say about the metrics of a chart: what its source does, or why it is empty.
fn details(metrics: &[&SourceMetric]) -> Option<String> {
    let Some(first) = metrics.first() else {
        return Some("This source does not report it".into());
    };
    if !metrics.iter().any(|metric| metric.has_history()) {
        return Some("Waiting for the next reading".into());
    }
    let count = metrics.len();
    let left_out = (count > MAX_LINES).then(|| format!("The {MAX_LINES} highest of {count}"));
    let help = first.help.clone().filter(|_| !is_mixed(metrics));
    let details: Vec<String> = left_out.into_iter().chain(help).collect();
    (!details.is_empty()).then(|| details.join(" · "))
}

impl Render for SourceCard {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        super::testing::count_render("SourceCard");
        adaptive(cx, Self::content)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::views::testing::{fake_sources, fake_sources_down};

    #[test]
    fn the_sidebar_shows_the_first_chart_of_a_source() {
        let mut app = AppConfig::default();
        let mut snapshot = fake_sources();
        let shown = summary(&snapshot, &app);
        // The highest of its connections, active and idle.
        assert_eq!((shown.lines.len(), shown.end), (2, 2));
        assert_eq!(shown.reading, "5");

        snapshot.sources[0]
            .metrics
            .retain(|it| it.kind == MetricKind::Counter);
        snapshot.sources[0].metrics[0].rate = Some(2.);
        assert_eq!(summary(&snapshot, &app).reading, "2/s");

        let down = summary(&fake_sources_down(), &app);
        assert_eq!((down.lines.len(), &*down.reading), (2, "Down"));

        // The one chosen on the page, unless it is off.
        let mut other = fake_sources_down().sources.remove(0);
        other.id = "other".into();
        snapshot.sources.push(other);
        app.sources.selected = Some("other".into());
        assert_eq!(summary(&snapshot, &app).reading, "Down");
        snapshot.sources[1].health = SourceHealth::Disabled;
        assert_eq!(summary(&snapshot, &app).reading, "2/s");

        let none = summary(&ExternalSourcesSnapshot::default(), &app);
        assert_eq!((none.lines.len(), none.reading), (0, format::or_dash(None)));
    }

    fn line(peak: f32, seconds: usize) -> (Measured, Hsla) {
        let line = Measured {
            track: "line".into(),
            samples: [Some(peak / 2.), None, Some(peak)].into(),
            end: 3,
            seconds,
        };
        (line, Hsla::default())
    }

    #[test]
    fn a_legend_has_only_what_tells_lines_apart() {
        let labels = |stat: &str| {
            let labels = [("app", "api"), ("stat", stat)];
            labels.map(|(key, value)| (key.to_owned(), value.to_owned()))
        };
        let (p50, p95) = (labels("p50"), labels("p95"));
        let named = |source, metric, labels| Named {
            source,
            metric,
            labels,
        };
        let latency = named("API", "http_latency_ms", &p50);
        let other = named("API", "http_latency_ms", &p95);
        assert_eq!(names(&[latency, other]), ["P50", "P95"]);
        let queue = named("API", "queue_length", &[]);
        assert_eq!(
            names(&[latency, queue]),
            ["HTTP Latency · API · P50", "Queue Length"]
        );
        let elsewhere = named("Shop", "queue_length", &[]);
        assert_eq!(names(&[queue, elsewhere]), ["API", "Shop"]);
        assert_eq!(names(&[queue]), ["Queue Length"]);
        assert_eq!(latency.full(), "HTTP Latency · API · P50");
    }

    #[test]
    fn lines_share_a_scale_unless_one_would_be_flat() {
        let axis = |lines, is_mixed| plot(lines, is_mixed, Some("ms".into())).1.values;
        let far_apart = || vec![line(3., 5), line(900., 5)];
        assert!(matches!(
            axis(far_apart(), false),
            ValueAxis::Amount { top: 1000., .. }
        ));
        assert!(matches!(axis(far_apart(), true), ValueAxis::Unit("%")));
        assert!(matches!(
            axis(vec![line(3., 5), line(9., 5)], true),
            ValueAxis::Amount { top: 10., .. }
        ));
        let (_, axes) = plot(vec![line(1., 5), line(1., 30)], false, None);
        assert_eq!(axes.seconds, 30, "that of the slowest one");
    }
}
