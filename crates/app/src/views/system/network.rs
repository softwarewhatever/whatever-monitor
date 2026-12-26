use gpui::{
    App, Context, Div, IntoElement, Pixels, Render, SharedString, Size, Subscription, Window, div,
    prelude::*, px,
};
use monitor_core::{AdapterKind, NetworkAdapter, NetworkRates, NetworkSnapshot, NetworkTotal};
use monitor_design::{
    Emblem, EmblemState, NETWORK_ICON, ShapeName, TabularNumbers, Theme, TypeScaleExt, type_scale,
};

use super::{DESCRIBED_HEIGHT, Section, Tiles, body, described, nothing};
use crate::{
    config::AppConfig,
    format,
    hub::{Hub, TopicSubscription},
    views::page::adaptive,
};

/// Every network adapter, and what goes through it.
pub struct Network {
    network: TopicSubscription<NetworkSnapshot>,
    _config: Subscription,
}

impl Section for Network {
    const NAME: &'static str = "Network";

    fn new(cx: &mut Context<Self>) -> Self {
        Self {
            network: cx.global::<Hub>().clone().subscribe(cx),
            // Which adapters are shown.
            _config: cx.observe_global::<AppConfig>(|_, cx| cx.notify()),
        }
    }

    fn height(&self, width: Pixels, cx: &App) -> Pixels {
        let network = self.network.latest(cx);
        let count = network.map_or(0, |network| shown(&network, cx).count());
        tiles(count, width).total_height()
    }
}

const RATES_HEIGHT: Pixels = px(40.);

fn tiles(count: usize, width: Pixels) -> Tiles {
    Tiles::new(count, width, DESCRIBED_HEIGHT + RATES_HEIGHT + px(44.))
}

/// Without those that only connect programs of this machine, unless the user wants them too.
fn shown<'a>(
    network: &'a NetworkSnapshot,
    cx: &App,
) -> impl Iterator<Item = &'a NetworkAdapter> + use<'a> {
    let all = cx.global::<AppConfig>().system.virtual_adapters;
    let adapters = network.adapters.iter();
    adapters.filter(move |adapter| all || !adapter.info.kind.is_internal())
}

impl Network {
    fn content(&mut self, size: Size<Pixels>, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let Some(network) = self.network.latest(cx) else {
            return body::<Self>().child(nothing("No data", cx));
        };
        let adapters: Vec<_> = shown(&network, cx).collect();
        if adapters.is_empty() {
            return body::<Self>().child(nothing("No network adapter found", cx));
        }
        let tiles = tiles(adapters.len(), size.width);
        let adapters = adapters.into_iter().map(|adapter| tile(adapter, cx));
        body::<Self>().child(tiles.grid(adapters, cx))
    }
}

impl Render for Network {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        crate::views::testing::count_render("Network");
        adaptive(cx, Self::content)
    }
}

fn tile(adapter: &NetworkAdapter, cx: &App) -> Div {
    let info = &adapter.info;
    let id = SharedString::from(info.name.clone());
    let shape = match info.kind {
        AdapterKind::Wired => ShapeName::Clover4,
        AdapterKind::Wireless => ShapeName::Fan,
        AdapterKind::Mobile => ShapeName::Arch,
        AdapterKind::Tunnel => ShapeName::Cookie7,
        AdapterKind::Bridge | AdapterKind::Virtual => ShapeName::PixelCircle,
    };
    // Its color says whether it is connected.
    let emblem =
        Emblem::new(id, NETWORK_ICON, shape).measured(EmblemState::of_known(adapter.connected));
    let name = info.model.as_ref().unwrap_or(&info.name).clone();
    let rates = adapter.rates;
    let total = adapter.total;
    div()
        .debug_selector(|| format!("adapter-{}", info.name))
        .p_4()
        .flex()
        .flex_col()
        .gap_3()
        .child(described(
            emblem,
            label(adapter),
            name,
            addresses(adapter),
            cx,
        ))
        .child(
            div()
                .h(RATES_HEIGHT)
                .flex()
                .gap_4()
                .child(traffic(
                    "Received",
                    rates.map(|NetworkRates { received, .. }| received),
                    total.map(|NetworkTotal { received, .. }| received),
                    cx,
                ))
                .child(traffic(
                    "Sent",
                    rates.map(|NetworkRates { sent, .. }| sent),
                    total.map(|NetworkTotal { sent, .. }| sent),
                    cx,
                )),
        )
}

/// "Wired · 1 Gbit/s"
fn label(adapter: &NetworkAdapter) -> SharedString {
    let state = if adapter.connected {
        adapter
            .link_mbps
            .map(|speed| format::link_speed(speed).to_string())
    } else {
        Some("Not connected".into())
    };
    format::join([Some(adapter.info.kind.label().to_owned()), state])
}

/// "enp34s0 · 192.168.1.2", without the kernel's name if it is already the title.
fn addresses(adapter: &NetworkAdapter) -> SharedString {
    let name = adapter.info.model.as_ref();
    let name = name.map(|_| adapter.info.name.clone());
    let addresses = adapter.addresses.iter().map(ToString::to_string);
    format::join([name].into_iter().chain(addresses.map(Some)))
}

/// The speed now, over how much it was in all.
fn traffic(label: &'static str, rate: Option<u64>, total: Option<u64>, cx: &App) -> Div {
    let scheme = Theme::of(cx);
    let total = match total {
        Some(total) => format!("{label} · {}", format::bytes(total)).into(),
        None => SharedString::from(label),
    };
    div()
        .flex_1()
        .min_w_0()
        .tabular_numbers()
        .child(
            div()
                .truncate()
                .type_emphasized(type_scale::TITLE_MEDIUM)
                .text_color(scheme.on_surface)
                .child(format::or_dash(rate.map(format::bytes_per_second))),
        )
        .child(
            div()
                .truncate()
                .type_style(type_scale::BODY_SMALL)
                .text_color(scheme.on_surface_variant)
                .child(total),
        )
}

#[cfg(test)]
mod tests {
    use monitor_core::NetworkAdapterInfo;

    use super::*;

    #[test]
    fn says_what_is_known_about_an_adapter() {
        let mut adapter = NetworkAdapter {
            info: NetworkAdapterInfo {
                name: "enp34s0".into(),
                model: Some("Card".into()),
                kind: AdapterKind::Wired,
            }
            .into(),
            connected: true,
            link_mbps: Some(2500),
            addresses: vec!["192.168.1.2".parse().unwrap()],
            ..Default::default()
        };
        assert_eq!(label(&adapter), "Wired · 2.5 Gbit/s");
        assert_eq!(addresses(&adapter), "enp34s0 · 192.168.1.2");
        adapter.connected = false;
        assert_eq!(label(&adapter), "Wired · Not connected");
        adapter.connected = true;
        adapter.link_mbps = None;
        assert_eq!(label(&adapter), "Wired");
        adapter.info = NetworkAdapterInfo::default().into();
        assert_eq!(addresses(&adapter), "192.168.1.2", "its name is the title");
    }
}
