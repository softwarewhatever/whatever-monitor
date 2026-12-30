//! How much went through an adapter over the past hours, days and months.

use std::time::Duration;

use gpui::{
    App, ClipboardItem, Context, Div, Entity, IntoElement, Pixels, Render, SharedString, Size,
    StyleRefinement, Subscription, Window, div, prelude::*, px,
};
use monitor_core::{
    AdapterTraffic, KeeperStatus, NetworkAdapter, NetworkMetric, NetworkSnapshot, NetworkTotal,
    TrafficHistorySnapshot, TrafficKeeper, TrafficPeriod, TrafficSpan,
};
use monitor_design::{
    BarChart, BarGroup, Button, ChartClass, ChartStyle, ClickMenu, Icon, SEAM, Segment,
    SegmentedButtons, TabularNumbers, Theme, TypeScaleExt, corner, series_color, type_scale,
};

use super::chosen;
use crate::{
    config::AppConfig,
    format,
    hub::{Hub, TopicSubscription},
    time_machine::TimeMachine,
    views::{
        chart::Plotted,
        page::{adaptive, detail_tiles},
    },
};

/// A part of the network page, with its subscriptions.
pub struct TrafficHistory {
    traffic: TopicSubscription<TrafficHistorySnapshot>,
    bars: Entity<TrafficBars>,
}

fn span_label(span: TrafficSpan) -> &'static str {
    match span {
        TrafficSpan::Hours => "Hours",
        TrafficSpan::Days => "Days",
        TrafficSpan::Months => "Months",
    }
}

fn of_adapter<'a>(
    traffic: &'a TrafficHistorySnapshot,
    adapter: &NetworkAdapter,
) -> Option<&'a AdapterTraffic> {
    let mut adapters = traffic.adapters.iter();
    adapters.find(|it| it.name == adapter.info.name)
}

/// Whether anything was counted.
fn has_any(traffic: &AdapterTraffic) -> bool {
    let mut spans = TrafficSpan::ALL.into_iter();
    spans.any(|span| sum(traffic.periods(span)).is_some())
}

/// Without those that were not counted. `None` if that is all of them.
fn sum(periods: &[TrafficPeriod]) -> Option<NetworkTotal> {
    let counted = periods.iter().filter_map(|period| period.traffic);
    counted.reduce(|sum, traffic| sum + traffic)
}

impl TrafficHistory {
    /// Fits "1023.9 MiB".
    const MIN_TILE_WIDTH: Pixels = px(136.);

    pub fn new<V: 'static>(cx: &mut Context<V>) -> Self {
        Self {
            traffic: cx.global::<Hub>().clone().subscribe(cx),
            bars: cx.new(TrafficBars::new),
        }
    }

    pub fn element(&self, adapter: Option<&NetworkAdapter>, width: Pixels, cx: &App) -> Div {
        let part = div()
            .debug_selector(|| "traffic-history".into())
            .flex_none()
            .flex()
            .flex_col()
            .gap_3();
        let Some(traffic) = self.traffic.latest(cx) else {
            return part
                .child(Self::title(false, cx))
                .child(note("No data", cx));
        };
        let is_past = TimeMachine::global(cx).read(cx).moment().is_some();
        let counted = adapter
            .and_then(|adapter| of_adapter(&traffic, adapter))
            .filter(|counted| has_any(counted));
        let keeper = traffic.keeper.as_ref();
        let part = part
            .child(Self::title(counted.is_some(), cx))
            .children(keeper.and_then(|keeper| status(keeper, is_past, cx)));
        let Some(counted) = counted else {
            // What to do about it is said already.
            let is_kept = keeper.is_none_or(|keeper| keeper.status == KeeperStatus::Running);
            return part.when(is_kept, |part| part.child(nothing_counted(keeper, cx)));
        };
        let style = StyleRefinement::default().w_full().flex_none();
        part.child(self.bars.clone().cached(style.h(TrafficBars::HEIGHT)))
            .child(
                detail_tiles(totals(counted), width, Self::MIN_TILE_WIDTH, cx)
                    .debug_selector(|| "traffic-totals".into()),
            )
    }

    /// Offers how to divide the past, if there is anything to divide.
    fn title(has_bars: bool, cx: &App) -> Div {
        let span = cx.global::<AppConfig>().network.span;
        let selected = TrafficSpan::ALL.iter().position(|other| *other == span);
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap_2()
            .child(
                div()
                    .type_style(type_scale::TITLE_MEDIUM)
                    .text_color(Theme::of(cx).on_surface)
                    .child("Traffic history"),
            )
            .children(has_bars.then(|| {
                div().debug_selector(|| "traffic-spans".into()).child(
                    SegmentedButtons::new(
                        "traffic-spans",
                        TrafficSpan::ALL.map(|span| Segment::label(span_label(span))),
                        selected.unwrap_or_default(),
                    )
                    .on_change(|index, _, cx| {
                        AppConfig::update(cx, |app| app.network.span = TrafficSpan::ALL[index]);
                    }),
                )
            }))
    }
}

fn note(text: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .type_style(type_scale::BODY_MEDIUM)
        .text_color(Theme::of(cx).on_surface_variant)
        .child(text.into())
}

fn nothing_counted(keeper: Option<&TrafficKeeper>, cx: &App) -> Div {
    let text = match keeper {
        Some(keeper) => format!(
            "Nothing was counted for this adapter yet. {} saves its counts every few minutes.",
            keeper.name
        ),
        None => "Nothing was counted for this adapter.".into(),
    };
    note(text, cx).debug_selector(|| "traffic-nothing".into())
}

/// Why nothing is being counted, and what to do about it. `None` if it is.
fn status(keeper: &TrafficKeeper, is_past: bool, cx: &App) -> Option<Div> {
    let name = &keeper.name;
    let is_installed = match keeper.status {
        KeeperStatus::Running => return None,
        KeeperStatus::Stopped => true,
        KeeperStatus::NotInstalled => false,
    };
    // Nothing can be done about it anymore.
    if is_past {
        let state = if is_installed { "running" } else { "installed" };
        let text = format!("{name} was not {state} then, so this was not being counted.");
        return Some(note(text, cx).debug_selector(|| "traffic-status".into()));
    }
    let (title, reason) = if is_installed {
        (
            format!("{name} is turned off"),
            format!(
                "{name} counts what goes through your network, also while this app is closed. It is \
                 installed, but its service is not running, so nothing is being counted now."
            ),
        )
    } else {
        (
            format!("Install {name} to see the past"),
            format!(
                "Linux does not remember how much went through your network. {name} is a small \
                 service that counts it, also while this app is closed. From then on, the hours, \
                 days and months appear here."
            ),
        )
    };
    let instruction: SharedString = match (keeper.setup.len(), is_installed) {
        (0, true) => format!("Start the service of {name} to count again.").into(),
        (0, false) => {
            format!("Install {name} with your system's package manager, and start its service.")
                .into()
        }
        (1, _) => "Run this in a terminal:".into(),
        _ => "Run these in a terminal, one after the other:".into(),
    };
    let scheme = Theme::of(cx);
    let commands = keeper.setup.iter().enumerate();
    Some(
        div()
            .debug_selector(|| "traffic-setup".into())
            .p_4()
            .flex()
            .flex_col()
            .gap_3()
            .rounded(corner::L)
            .bg(scheme.tertiary_container)
            .text_color(scheme.on_tertiary_container)
            .type_style(type_scale::BODY_MEDIUM)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .type_emphasized(type_scale::TITLE_MEDIUM)
                    .child(
                        Icon::new("history")
                            .size(px(20.))
                            .color(scheme.on_tertiary_container),
                    )
                    .child(div().min_w_0().child(title)),
            )
            .child(reason)
            .child(instruction)
            .when(!keeper.setup.is_empty(), |card| {
                card.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(SEAM)
                        .children(commands.map(|(index, text)| command(index, text, cx))),
                )
            }),
    )
}

/// It is only copied: running it needs the user's password, and is theirs to decide.
fn command(index: usize, text: &str, cx: &App) -> Div {
    const CONFIRM_FOR: Duration = Duration::from_secs(2);
    let scheme = Theme::of(cx);
    let text = SharedString::from(text.to_owned());
    div()
        .flex()
        .items_center()
        .gap_2()
        .pl_3()
        .pr_2()
        .py_1()
        .rounded(corner::S)
        .bg(scheme.surface_container_lowest)
        .text_color(scheme.on_surface)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .font_family("monospace")
                .child(text.clone()),
        )
        .child(
            div()
                .flex_none()
                .debug_selector(|| format!("copy-{index}"))
                .child(
                    Button::new(("copy", index), "Copy")
                        .text()
                        .icon("copy")
                        .confirm("Copied", CONFIRM_FOR)
                        .on_click(move |_, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(text.to_string()));
                        }),
                ),
        )
}

/// The periods that the moment shown is in. They are not over then, and are not called "today" since
/// that moment may be long ago.
fn totals(traffic: &AdapterTraffic) -> Vec<(&'static str, SharedString)> {
    let latest = |span| {
        let period = traffic.periods(span).last();
        let total = period.and_then(|period| period.traffic);
        format::or_dash(total.map(|total| format::bytes(total.both())))
    };
    let mut rows = vec![
        ("This hour", latest(TrafficSpan::Hours)),
        ("This day", latest(TrafficSpan::Days)),
        ("This month", latest(TrafficSpan::Months)),
    ];
    rows.extend(
        traffic
            .since
            .map(|since| ("Counted since", format::date(since))),
    );
    rows
}

/// The bars, for the adapter and the periods chosen in the config. Only what is in it changes, and
/// seldom, so cache it.
struct TrafficBars {
    network: TopicSubscription<NetworkSnapshot>,
    traffic: TopicSubscription<TrafficHistorySnapshot>,
    _config: Subscription,
}

impl TrafficBars {
    const HEIGHT: Pixels = px(224.);
    const PADDING: Pixels = px(12.);

    fn new(cx: &mut Context<Self>) -> Self {
        let hub = cx.global::<Hub>().clone();
        Self {
            network: hub.subscribe(cx),
            traffic: hub.subscribe(cx),
            _config: cx.observe_global::<AppConfig>(|_, cx| cx.notify()),
        }
    }

    fn content(&mut self, size: Size<Pixels>, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let config = &cx.global::<AppConfig>().network;
        let span = config.span;
        let network = self.network.latest(cx);
        let traffic = self.traffic.latest(cx);
        let adapter = network.as_ref().and_then(|network| chosen(network, config));
        let counted = adapter
            .zip(traffic.as_ref())
            .and_then(|(adapter, traffic)| of_adapter(traffic, adapter));
        let periods = counted.map_or(&[][..], |counted| counted.periods(span));

        let scheme = Theme::of(cx);
        let metrics = [NetworkMetric::Received, NetworkMetric::Sent];
        let colors = metrics.map(|metric| series_color(metric.color_slot(), cx));
        let class = ChartClass::Totals;
        let style = class.resolve(config.history_style);
        let is_stacked = style == ChartStyle::Stacked;
        let top = top(periods, is_stacked);
        let total = sum(periods);
        let amounts = metrics.map(|metric| total.map(|total| amount(metric, total)));
        let legend = metrics.into_iter().zip(colors).zip(amounts);
        let legend = legend.map(|((metric, color), amount)| {
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(div().flex_none().size_2().rounded_full().bg(color))
                .child(metric.label())
                .child(
                    div()
                        .tabular_numbers()
                        .child(format::or_dash(amount.map(format::bytes))),
                )
        });
        let chart = div()
            .size_full()
            .p(Self::PADDING)
            .rounded(corner::L)
            .bg(scheme.secondary_container)
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex_none()
                    .flex()
                    .gap_4()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .type_style(type_scale::BODY_SMALL)
                    .text_color(scheme.on_secondary_container)
                    .children(legend),
            )
            .child(
                div().flex_1().min_h_0().child(
                    BarChart::new(
                        "bars",
                        size.width - Self::PADDING * 2.,
                        periods.iter().map(|period| group(period, span, top)),
                        colors,
                        scheme.on_secondary_container,
                    )
                    .stacked(is_stacked)
                    .marks([0, 1, 2, 3, 4].map(|quarter| format::round_bytes(top / 4 * quarter))),
                ),
            );
        ClickMenu::new("traffic-bars", chart, []).styles(class, style, |style, cx| {
            AppConfig::update(cx, |app| app.network.history_style = style);
        })
    }
}

impl Render for TrafficBars {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        crate::views::testing::count_render("TrafficBars");
        adaptive(cx, Self::content)
    }
}

fn amount(metric: NetworkMetric, total: NetworkTotal) -> u64 {
    match metric {
        NetworkMetric::Received => total.received,
        NetworkMetric::Sent => total.sent,
    }
}

/// What the top of the chart stands for. A power of two, so that its quarters are round numbers.
fn top(periods: &[TrafficPeriod], is_stacked: bool) -> u64 {
    const MIN: u64 = 1 << 20;
    let totals = periods.iter().filter_map(|period| period.traffic);
    let height = |total: NetworkTotal| match is_stacked {
        true => total.received.saturating_add(total.sent),
        false => total.received.max(total.sent),
    };
    let peak = totals.map(height).max();
    let top = peak.unwrap_or_default().checked_next_power_of_two();
    top.unwrap_or(u64::MAX).max(MIN)
}

fn group(period: &TrafficPeriod, span: TrafficSpan, top: u64) -> BarGroup {
    let name = format::full_period(period.start, span);
    BarGroup {
        label: format::period(period.start, span),
        description: match period.traffic {
            Some(NetworkTotal { received, sent }) => format!(
                "{name}: received {}, sent {}",
                format::bytes(received),
                format::bytes(sent)
            ),
            None => format!("{name}: not counted"),
        }
        .into(),
        values: period.traffic.map(|total| {
            let parts = [total.received, total.sent];
            parts.map(|part| format::fraction(part, top)).to_vec()
        }),
    }
}

#[cfg(test)]
mod tests {
    use monitor_core::Timestamp;

    use super::*;

    fn period(traffic: Option<(u64, u64)>) -> TrafficPeriod {
        TrafficPeriod {
            start: Timestamp(1_798_000_000_000),
            traffic: traffic.map(|(received, sent)| NetworkTotal { received, sent }),
        }
    }

    #[test]
    fn what_was_not_counted_is_not_zero() {
        let unknown = period(None);
        let none = period(Some((0, 0)));
        assert_eq!(sum(&[unknown, unknown]), None);
        assert_eq!(sum(&[unknown, none]), Some(NetworkTotal::default()));
        let group = |period| group(&period, TrafficSpan::Days, 1 << 20);
        assert_eq!(group(unknown).values, None);
        assert!(group(unknown).description.ends_with("not counted"));
        assert_eq!(group(none).values, Some(vec![0., 0.]));
        assert!(
            totals(&AdapterTraffic::default())
                .iter()
                .all(|(_, it)| it == "–")
        );
    }

    #[test]
    fn the_top_of_the_chart_is_above_every_bar() {
        assert_eq!(top(&[], false), 1 << 20);
        assert_eq!(
            top(&[period(Some((5 << 20, 9 << 20))), period(None)], false),
            16 << 20
        );
        let both = [period(Some((9 << 20, 9 << 20)))];
        assert_eq!((top(&both, false), top(&both, true)), (16 << 20, 32 << 20));
        assert_eq!(top(&[period(Some((16 << 20, 0)))], false), 16 << 20);
        assert_eq!(top(&[period(Some((u64::MAX, 9)))], true), u64::MAX);
    }
}
