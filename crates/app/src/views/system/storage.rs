use std::sync::Arc;

use gpui::{
    App, Context, Div, IntoElement, Pixels, Render, SharedString, Size, Window, div, prelude::*, px,
};
use monitor_core::{Disk, DiskSnapshot, NetworkShare, NetworkSnapshot, Ssd, SsdSnapshot, Volume};
use monitor_design::{
    Connected, Emblem, EmblemState, MetricBar, NETWORK_ICON, SEAM, ShapeName, Theme, TypeScaleExt,
    type_scale,
};

use super::{DESCRIBED_HEIGHT, NOTHING_HEIGHT, Section, body, described, nothing};
use crate::{
    format,
    hub::{Hub, TopicSubscription},
    layout::Page,
    views::page::adaptive,
};

/// Every disk with what is mounted from it, and what is mounted from other computers.
pub struct Storage {
    disks: TopicSubscription<DiskSnapshot>,
    ssds: TopicSubscription<SsdSnapshot>,
    network: TopicSubscription<NetworkSnapshot>,
}

const PADDING: Pixels = px(16.);
/// Between the volumes, and also over the first one.
const GAP: Pixels = px(12.);

impl Section for Storage {
    const NAME: &'static str = "Storage";

    fn new(cx: &mut Context<Self>) -> Self {
        let hub = cx.global::<Hub>().clone();
        Self {
            disks: hub.subscribe(cx),
            ssds: hub.subscribe(cx),
            network: hub.subscribe(cx),
        }
    }

    fn height(&self, _: Pixels, cx: &App) -> Pixels {
        let volumes = self.volume_counts(cx);
        let Some(seams) = volumes.len().checked_sub(1) else {
            return NOTHING_HEIGHT;
        };
        let cards = volumes.into_iter().map(card_height);
        cards.fold(SEAM * seams as f32, |sum, height| sum + height)
    }
}

fn card_height(volumes: usize) -> Pixels {
    PADDING * 2. + DESCRIBED_HEIGHT + (GAP + MetricBar::HEIGHT) * volumes as f32
}

impl Storage {
    fn shares(&self, cx: &App) -> Option<Arc<NetworkSnapshot>> {
        let network = self.network.latest(cx);
        network.filter(|network| !network.shares.is_empty())
    }

    /// How many volumes each card has.
    fn volume_counts(&self, cx: &App) -> Vec<usize> {
        let disks = self.disks.latest(cx);
        let disks = disks.iter().flat_map(|disks| &disks.disks);
        let shares = self.shares(cx).map(|network| network.shares.len());
        disks.map(|disk| disk.volumes.len()).chain(shares).collect()
    }

    fn content(&mut self, _: Size<Pixels>, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let count = self.volume_counts(cx).len();
        let disks = self.disks.latest(cx);
        if count == 0 {
            let text = if disks.is_some() {
                "No disk found"
            } else {
                "No data"
            };
            return body::<Self>().child(nothing(text, cx));
        }
        let ssds = self.ssds.latest(cx);
        let disks = disks.iter().flat_map(|disks| &disks.disks);
        let disks = disks.enumerate().map(|(index, disk)| {
            let mut ssds = ssds.iter().flat_map(|ssds| &ssds.ssds);
            let ssd = ssds.find(|ssd| ssd.info.name == disk.info.name);
            disk_card(index, disk, ssd, cx)
        });
        let shares = self
            .shares(cx)
            .map(|network| shares_card(&network.shares, cx));
        let cards = disks.chain(shares).enumerate();
        let background = Theme::of(cx).surface_container_high;
        body::<Self>()
            .gap(SEAM)
            .children(cards.map(|(index, card)| {
                card.p(PADDING)
                    .flex()
                    .flex_col()
                    .gap(GAP)
                    .bg(background)
                    .connected(index, count, 1)
            }))
    }
}

impl Render for Storage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        crate::views::testing::count_render("Storage");
        adaptive(cx, Self::content)
    }
}

fn disk_card(index: usize, disk: &Disk, ssd: Option<&Ssd>, cx: &App) -> Div {
    let emblem = Emblem::new(("disk", index), Page::Disks.icon(), Page::Disks.shape())
        .measured(EmblemState::of_load(disk.space_percent()));
    let info = &disk.info;
    let name = info.model.as_ref().unwrap_or(&info.name).clone();
    let detail = format::join([
        Some(format::bytes(info.size).to_string()),
        ssd.and_then(|ssd| ssd.temperature_celsius)
            .map(|celsius| format!("{celsius:.0} °C")),
        disk.volumes
            .is_empty()
            .then(|| "Nothing mounted".to_owned()),
    ]);
    let label = format::disk_kind(info).unwrap_or_else(|| "Disk".into());
    div()
        .child(described(emblem, label, name, detail, cx))
        .children(disk.volumes.iter().map(|volume| {
            let filesystem = volume.filesystem.clone();
            volume_row(&volume.mount_point, filesystem, volume, cx)
        }))
}

fn shares_card(shares: &[NetworkShare], cx: &App) -> Div {
    let emblem = Emblem::new("shares", NETWORK_ICON, ShapeName::Bun);
    let count = format::count(shares.len() as u32, "folder", "folders");
    div()
        .debug_selector(|| "system-shares".into())
        .child(described(
            emblem,
            "Network",
            "On other computers",
            count,
            cx,
        ))
        .children(shares.iter().map(|share| {
            let volume = &share.volume;
            let detail = format!("{} · {}", volume.filesystem, volume.mount_point);
            volume_row(&share.source, detail, volume, cx)
        }))
}

/// Without a bar if its space is not known: an empty one would look like an empty volume.
fn volume_row(name: &str, detail: String, volume: &Volume, cx: &App) -> Div {
    let name = SharedString::from(name.to_owned());
    let row = div().h(MetricBar::HEIGHT);
    match volume.space {
        Some(space) => row.child(
            MetricBar::new(
                // Two may have the same name, but not the same place.
                SharedString::from(volume.mount_point.clone()),
                name,
                format::part_of(space.used, space.total),
                format::fraction(space.used, space.total),
            )
            .detail(Some(detail.into())),
        ),
        None => row
            .flex()
            .gap_2()
            .type_style(type_scale::BODY_SMALL)
            .text_color(Theme::of(cx).on_surface_variant)
            .child(div().flex_1().min_w_0().truncate().child(name))
            .child(div().flex_none().child("Space unknown")),
    }
}
