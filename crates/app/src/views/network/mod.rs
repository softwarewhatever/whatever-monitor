mod history;

use gpui::{
    Context, Div, Entity, IntoElement, Pixels, Render, SharedString, Size, StyleRefinement,
    Subscription, Window, div, prelude::*, px,
};
use monitor_core::{Lines, NetworkAdapter, NetworkMetric, NetworkRates, NetworkSnapshot};
use monitor_design::{ChartStyle, Chip, EmblemState};

use super::{
    chart::{MetricChart, PageChart, Plotted, ValueAxis},
    page::{Heading, adaptive, detail_tiles, reading, toggle, toggles},
};
use crate::{
    config::{AppConfig, ChartConfig, NetworkConfig},
    format,
    hub::{Hub, TopicSubscription},
    layout::Page,
    selection::Selection,
};
use history::TrafficHistory;

/// Shows one network adapter, chosen in the config: what goes through it now, and what did over the
/// past months.
pub struct NetworkPage {
    config: NetworkConfig,
    network: TopicSubscription<NetworkSnapshot>,
    chart: Entity<MetricChart<NetworkChart>>,
    /// Exists only while it is turned on.
    history: Option<TrafficHistory>,
    _config: Subscription,
}

/// Those that the user can choose from.
fn offered<'a>(
    network: &'a NetworkSnapshot,
    config: &NetworkConfig,
) -> impl Iterator<Item = &'a NetworkAdapter> + Clone + use<'a> {
    let all = config.virtual_adapters;
    let adapters = network.adapters.iter();
    adapters.filter(move |adapter| all || !adapter.info.kind.is_internal())
}

/// The first one that is connected, if the one chosen is not there. It may be unplugged, or not be
/// there yet at a past moment.
fn chosen<'a>(network: &'a NetworkSnapshot, config: &NetworkConfig) -> Option<&'a NetworkAdapter> {
    let mut adapters = offered(network, config);
    let is_chosen =
        |adapter: &&NetworkAdapter| Some(&adapter.info.name) == config.selected.as_ref();
    let connected = |adapter: &&NetworkAdapter| adapter.connected;
    let found = adapters.clone().find(is_chosen);
    found
        .or_else(|| adapters.clone().find(connected))
        .or_else(|| adapters.next())
}

impl NetworkPage {
    /// Fits an address of version 4 and most speeds.
    const MIN_DETAIL_WIDTH: Pixels = px(136.);

    pub fn new(cx: &mut Context<Self>) -> Self {
        let config = cx.global::<AppConfig>().network.clone();
        Self {
            network: cx.global::<Hub>().clone().subscribe(cx),
            chart: cx.new(MetricChart::new),
            history: config.history.then(|| TrafficHistory::new(cx)),
            config,
            _config: cx.observe_global::<AppConfig>(|this, cx| {
                let config = &cx.global::<AppConfig>().network;
                if this.config != *config {
                    this.config = config.clone();
                    if this.config.history != this.history.is_some() {
                        let wanted = this.config.history;
                        this.history = wanted.then(|| TrafficHistory::new(cx));
                    }
                    cx.notify();
                }
            }),
        }
    }

    fn content(&mut self, size: Size<Pixels>, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let config = &self.config;
        let network = self.network.latest(cx);
        let adapter = network.as_ref().and_then(|network| chosen(network, config));
        let rates = adapter.and_then(|adapter| adapter.rates);
        let speed = rates.map(|rates| format::bytes_per_second(rates.both()));
        let chart_height =
            MetricChart::<NetworkChart>::min_height(cx.global::<AppConfig>(), size.width);
        let is_connected = adapter.is_some_and(|adapter| adapter.connected);

        div()
            .id("network")
            .debug_selector(|| "network-page".into())
            .size_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                Heading {
                    page: Page::Network,
                    state: EmblemState::of_known(is_connected),
                    details: network.iter().flat_map(|_| summary(adapter)).collect(),
                    value: Some(reading(cx).child(format::or_dash(speed)).into_any_element()),
                }
                .element(size.width, cx),
            )
            .children(network.as_ref().zip(adapter).and_then(|(network, shown)| {
                let offered: Vec<_> = offered(network, config).collect();
                (offered.len() > 1).then(|| Self::chooser(&offered, shown))
            }))
            .child(Self::toggles(config))
            .when(config.chart.shown, |page| {
                let style = StyleRefinement::default().w_full();
                page.child(
                    self.chart
                        .clone()
                        .cached(style.flex_1().min_h(chart_height)),
                )
            })
            .children(
                self.history
                    .as_ref()
                    .map(|history| history.element(adapter, size.width, cx)),
            )
            .when(config.details, |page| {
                page.children(adapter.map(|adapter| {
                    detail_tiles(rows(adapter), size.width, Self::MIN_DETAIL_WIDTH, cx)
                        .debug_selector(|| "network-details".into())
                }))
            })
    }

    fn chooser(offered: &[&NetworkAdapter], shown: &NetworkAdapter) -> Div {
        toggles(offered.iter().enumerate().map(|(index, adapter)| {
            let name = adapter.info.name.clone();
            div()
                .min_w_0()
                .debug_selector(|| format!("network-{name}"))
                .child(
                    Chip::new(("network", index), name.clone())
                        .filter(name == shown.info.name)
                        .on_click(move |_, _, cx| {
                            let name = name.clone();
                            AppConfig::update(cx, |app| app.network.selected = Some(name));
                        }),
                )
        }))
    }

    fn toggles(config: &NetworkConfig) -> Div {
        let chart = config.chart;
        // Each with whether it changes anything as things are.
        let all = [
            (
                true,
                toggle("Chart", chart.shown, |app, on| {
                    app.network.chart.shown = on;
                }),
            ),
            (
                chart.shown,
                toggle("Grid", chart.grid, |app, on| {
                    app.network.chart.grid = on;
                }),
            ),
            (
                chart.shown,
                toggle("Dots", chart.dots, |app, on| {
                    app.network.chart.dots = on;
                }),
            ),
            (
                true,
                toggle("History", config.history, |app, on| {
                    app.network.history = on;
                }),
            ),
            (
                true,
                toggle("Details", config.details, |app, on| {
                    app.network.details = on;
                }),
            ),
            (
                true,
                toggle("Virtual adapters", config.virtual_adapters, |app, on| {
                    app.network.virtual_adapters = on;
                }),
            ),
        ];
        toggles(
            all.into_iter()
                .filter(|(is_useful, _)| *is_useful)
                .map(|(_, toggle)| toggle),
        )
    }
}

impl Render for NetworkPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        adaptive(cx, Self::content)
    }
}

/// The lines under the title.
fn summary(adapter: Option<&NetworkAdapter>) -> [SharedString; 2] {
    let Some(adapter) = adapter else {
        return ["No network adapter found".into(), "".into()];
    };
    let info = &adapter.info;
    let name = info.model.as_ref().unwrap_or(&info.name).clone();
    let state = (!adapter.connected).then(|| "Not connected".to_owned());
    let speed = |rate: fn(NetworkRates) -> u64| {
        format::or_dash(adapter.rates.map(|it| format::bytes_per_second(rate(it))))
    };
    let speeds = format!(
        "Receiving {} · Sending {}",
        speed(|rates| rates.received),
        speed(|rates| rates.sent)
    );
    [
        format::join([Some(name), Some(info.kind.label().to_owned()), state]),
        speeds.into(),
    ]
}

/// What is not known shows a dash, so that the others stay in place.
fn rows(adapter: &NetworkAdapter) -> Vec<(&'static str, SharedString)> {
    let total = adapter.total;
    let bytes = |bytes: Option<u64>| format::or_dash(bytes.map(format::bytes));
    let rows = [
        ("Name", SharedString::from(adapter.info.name.clone())),
        (
            "Link speed",
            format::or_dash(adapter.link_mbps.map(format::link_speed)),
        ),
        // Since it appeared, which is mostly when the computer was turned on.
        ("Received since start", bytes(total.map(|it| it.received))),
        ("Sent since start", bytes(total.map(|it| it.sent))),
    ];
    let addresses = adapter.addresses.iter().map(|address| {
        let label = if address.is_ipv4() { "IPv4" } else { "IPv6" };
        (label, address.to_string().into())
    });
    rows.into_iter().chain(addresses).collect()
}

impl Plotted for NetworkMetric {
    fn label(self) -> &'static str {
        match self {
            Self::Received => "Received",
            Self::Sent => "Sent",
        }
    }

    fn color_slot(self) -> usize {
        match self {
            Self::Received => 0,
            Self::Sent => 1,
        }
    }
}

/// The recent speeds of the adapter chosen.
pub struct NetworkChart;

impl PageChart for NetworkChart {
    const NAME: &'static str = "NetworkChart";
    type Snapshot = NetworkSnapshot;
    type Metric = NetworkMetric;
    const BASE: &'static [NetworkMetric] = &[NetworkMetric::Received, NetworkMetric::Sent];

    fn config(app: &AppConfig) -> (ChartConfig, Selection<NetworkMetric>) {
        (app.network.chart, app.network.metrics)
    }

    fn selection(app: &mut AppConfig) -> &mut Selection<NetworkMetric> {
        &mut app.network.metrics
    }

    fn style(app: &mut AppConfig) -> &mut ChartStyle {
        &mut app.network.chart.style
    }

    fn lines<'a>(
        network: &'a NetworkSnapshot,
        app: &AppConfig,
    ) -> Option<(&'a Lines<NetworkMetric>, u64)> {
        let adapter = chosen(network, &app.network)?;
        Some((&adapter.chart.lines, network.history_end))
    }

    fn values(network: &NetworkSnapshot, app: &AppConfig) -> ValueAxis {
        let adapter = chosen(network, &app.network);
        let top = adapter.map_or(0, |adapter| adapter.chart.top);
        ValueAxis::Speed { top }
    }

    fn reading(network: &NetworkSnapshot, app: &AppConfig, metric: NetworkMetric) -> SharedString {
        let rates = chosen(network, &app.network).and_then(|adapter| adapter.rates);
        format::or_dash(rates.map(|rates| format::bytes_per_second(metric.of(rates))))
    }

    /// Both together, like at the top of the page.
    fn summary(network: &NetworkSnapshot, app: &AppConfig) -> SharedString {
        let rates = chosen(network, &app.network).and_then(|adapter| adapter.rates);
        format::or_dash(rates.map(|rates| format::bytes_per_second(rates.both())))
    }
}

#[cfg(test)]
mod tests;
