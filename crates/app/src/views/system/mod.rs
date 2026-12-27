//! Everything about the computer on one page: what it is, how busy and how full it is, and what is
//! in it and connected to it.

mod hardware;
mod network;
mod overview;
mod storage;
mod usage;

use gpui::{
    App, Context, Div, Entity, IntoElement, Pixels, Render, SharedString, Size, StyleRefinement,
    Subscription, Window, div, prelude::*, px,
};
use monitor_core::{CpuSnapshot, GpuSnapshot, MemorySnapshot, SystemSnapshot};
use monitor_design::{
    Connected, Emblem, EmblemState, SEAM, ShapeName, Theme, TypeScaleExt, last_span, type_scale,
};

use self::{
    hardware::Hardware, network::Network, overview::Overview, storage::Storage, usage::Usage,
};
use super::{
    hardware_detail,
    page::{Heading, adaptive, toggle, toggles},
};
use crate::{
    config::{AppConfig, SystemConfig, SystemTab},
    format,
    hub::{Hub, TopicSubscription},
    layout::Page,
};

impl SystemTab {
    const ALL: [Self; 2] = [Self::Overview, Self::Motherboard];

    fn label(self) -> &'static str {
        match self {
            Self::Overview => "Overview",
            Self::Motherboard => "Motherboard",
        }
    }
}

/// Lays out the sections. The gauges animate for a while after every sample, so each section is a
/// cached view: the others are not rebuilt meanwhile. One that is hidden does not exist, so that its
/// collectors can stop.
pub struct SystemPage {
    system: TopicSubscription<SystemSnapshot>,
    overview: Option<Entity<Overview>>,
    usage: Option<Entity<Usage>>,
    hardware: Option<Entity<Hardware>>,
    storage: Option<Entity<Storage>>,
    network: Option<Entity<Network>>,
    /// Only while the Motherboard tab is open.
    motherboard: Option<MotherboardTopics>,
    _config: Subscription,
}

struct MotherboardTopics {
    cpu: TopicSubscription<CpuSnapshot>,
    memory: TopicSubscription<MemorySnapshot>,
    gpus: TopicSubscription<GpuSnapshot>,
}

/// A part of the page that can be hidden.
trait Section: Render + Sized {
    const NAME: &'static str;
    /// Whether [`Section::NAME`] is over it. If not, it is clear what it is.
    const HAS_TITLE: bool = true;

    fn new(cx: &mut Context<Self>) -> Self;

    /// A cached view is not measured, so its parent must know.
    fn height(&self, width: Pixels, cx: &App) -> Pixels;
}

fn keep<S: Section>(section: &mut Option<Entity<S>>, is_wanted: bool, cx: &mut App) {
    if !is_wanted {
        *section = None;
    } else if section.is_none() {
        *section = Some(cx.new(S::new));
    }
}

impl SystemPage {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            system: cx.global::<Hub>().clone().subscribe(cx),
            overview: None,
            usage: None,
            hardware: None,
            storage: None,
            network: None,
            motherboard: None,
            _config: cx.observe_global::<AppConfig>(|this, cx| {
                this.follow_config(cx);
                cx.notify();
            }),
        };
        this.follow_config(cx);
        this
    }

    fn follow_config(&mut self, cx: &mut Context<Self>) {
        let config = cx.global::<AppConfig>().system;
        let is_overview = config.tab == SystemTab::Overview;
        keep(&mut self.overview, is_overview && config.overview, cx);
        keep(&mut self.usage, is_overview && config.usage, cx);
        keep(&mut self.hardware, is_overview && config.hardware, cx);
        keep(&mut self.storage, is_overview && config.storage, cx);
        keep(&mut self.network, is_overview && config.network, cx);
        if is_overview {
            self.motherboard = None;
        } else if self.motherboard.is_none() {
            let hub = cx.global::<Hub>().clone();
            self.motherboard = Some(MotherboardTopics {
                cpu: hub.subscribe(cx),
                memory: hub.subscribe(cx),
                gpus: hub.subscribe(cx),
            });
        }
    }

    fn content(&mut self, size: Size<Pixels>, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let config = cx.global::<AppConfig>().system;
        let system = self.system.latest(cx);
        let summary = match &system {
            Some(system) => summary(system),
            None => "No data".into(),
        };
        let width = size.width;
        let page = div()
            .id("system")
            .debug_selector(|| "system-page".into())
            .size_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                Heading {
                    page: Page::System,
                    state: EmblemState::of_known(system.is_some()),
                    details: vec![summary],
                    value: None,
                }
                .element(width, cx),
            )
            .child(Self::tabs(config.tab));
        match config.tab {
            SystemTab::Overview => page
                .child(Self::toggles(config))
                .children(section(self.overview.as_ref(), width, cx))
                .children(section(self.usage.as_ref(), width, cx))
                .children(section(self.hardware.as_ref(), width, cx))
                .children(section(self.storage.as_ref(), width, cx))
                .children(section(self.network.as_ref(), width, cx)),
            SystemTab::Motherboard => {
                let cpu = self.motherboard.as_ref().and_then(|mb| mb.cpu.latest(cx));
                let memory = self
                    .motherboard
                    .as_ref()
                    .and_then(|mb| mb.memory.latest(cx));
                let gpus = self.motherboard.as_ref().and_then(|mb| mb.gpus.latest(cx));
                page.child(hardware_detail::motherboard_hardware(
                    system.as_deref(),
                    cpu.as_deref(),
                    memory.as_deref(),
                    gpus.as_deref(),
                    width,
                    cx,
                ))
            }
        }
    }

    fn tabs(tab: SystemTab) -> Div {
        let selected = SystemTab::ALL.iter().position(|other| *other == tab);
        hardware_detail::tabs_bar(
            "system-tabs",
            "system-tabs",
            SystemTab::ALL.map(SystemTab::label),
            selected.unwrap_or_default(),
            |index, _, cx| {
                AppConfig::update(cx, |app| app.system.tab = SystemTab::ALL[index]);
            },
        )
    }

    fn toggles(config: SystemConfig) -> Div {
        toggles(
            [
                toggle(Overview::NAME, config.overview, |app, on| {
                    app.system.overview = on;
                }),
                toggle(Usage::NAME, config.usage, |app, on| app.system.usage = on),
                toggle(Hardware::NAME, config.hardware, |app, on| {
                    app.system.hardware = on;
                }),
                toggle(Storage::NAME, config.storage, |app, on| {
                    app.system.storage = on;
                }),
                toggle(Network::NAME, config.network, |app, on| {
                    app.system.network = on;
                }),
            ]
            .into_iter()
            // It only changes the network.
            .chain(config.network.then(|| {
                toggle("Virtual adapters", config.virtual_adapters, |app, on| {
                    app.system.virtual_adapters = on;
                })
            })),
        )
    }
}

impl Render for SystemPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        adaptive(cx, Self::content)
    }
}

/// The line under the title.
fn summary(system: &SystemSnapshot) -> SharedString {
    let info = &system.info;
    let chassis = info.chassis.map(|chassis| chassis.label().to_owned());
    let summary = format::join([info.model.clone(), chassis]);
    if summary.is_empty() {
        "Unknown computer".into()
    } else {
        summary
    }
}

fn section<S: Section>(section: Option<&Entity<S>>, width: Pixels, cx: &App) -> Option<Div> {
    let section = section?;
    let height = section.read(cx).height(width, cx);
    let style = StyleRefinement::default().w_full().flex_none().h(height);
    Some(
        div()
            .flex_none()
            .flex()
            .flex_col()
            .gap_2()
            .when(S::HAS_TITLE, |area| {
                area.child(
                    div()
                        .type_emphasized(type_scale::TITLE_MEDIUM)
                        .text_color(Theme::of(cx).on_surface)
                        .child(S::NAME),
                )
            })
            .child(
                div()
                    .debug_selector(|| format!("area-{}", S::NAME))
                    .child(section.clone().cached(style)),
            ),
    )
}

/// What a section is made of. It is as tall as it needs, which is what [`Section::height`] must say.
fn body<S: Section>() -> Div {
    div()
        .debug_selector(|| format!("section-{}", S::NAME))
        .w_full()
        .flex()
        .flex_col()
}

/// In place of a section with nothing in it.
fn nothing(text: &'static str, cx: &App) -> Div {
    div()
        .h(NOTHING_HEIGHT)
        .type_style(type_scale::BODY_MEDIUM)
        .text_color(Theme::of(cx).on_surface_variant)
        .child(text)
}

const NOTHING_HEIGHT: Pixels = px(20.);

/// Tiles of the same height that make up one piece.
#[derive(Clone, Copy)]
struct Tiles {
    count: usize,
    columns: usize,
    height: Pixels,
}

impl Tiles {
    /// The narrowest that fits an emblem next to a name.
    const MIN_WIDTH: Pixels = px(280.);

    /// In one column or two.
    fn new(count: usize, width: Pixels, height: Pixels) -> Self {
        Self {
            count,
            columns: if width >= Self::MIN_WIDTH * 2. { 2 } else { 1 },
            height,
        }
    }

    fn total_height(self) -> Pixels {
        if self.count == 0 {
            return NOTHING_HEIGHT;
        }
        let rows = self.count.div_ceil(self.columns);
        self.height * rows as f32 + SEAM * (rows - 1) as f32
    }

    fn grid<T: Styled + IntoElement>(self, tiles: impl IntoIterator<Item = T>, cx: &App) -> Div {
        let Self {
            count,
            columns,
            height,
        } = self;
        let background = Theme::of(cx).surface_container_high;
        div().grid().grid_cols(columns as u16).gap(SEAM).children(
            tiles.into_iter().enumerate().map(|(index, tile)| {
                tile.h(height)
                    .min_w_0()
                    .overflow_hidden()
                    .bg(background)
                    .connected(index, count, columns)
                    .when(index + 1 == count, |tile| {
                        tile.col_span(last_span(count, columns) as u16)
                    })
            }),
        )
    }
}

/// An emblem next to a few lines of text, which are cut short rather than wrapped.
fn described(
    emblem: Emblem,
    label: impl Into<SharedString>,
    name: impl Into<SharedString>,
    detail: impl Into<SharedString>,
    cx: &App,
) -> Div {
    let scheme = Theme::of(cx);
    div()
        .flex()
        .items_center()
        .gap_4()
        .child(div().flex_none().child(emblem.size(px(44.))))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .truncate()
                        .type_style(type_scale::LABEL_MEDIUM)
                        .text_color(scheme.primary)
                        .child(label.into()),
                )
                .child(
                    div()
                        .truncate()
                        .type_emphasized(type_scale::TITLE_SMALL)
                        .text_color(scheme.on_surface)
                        .child(name.into()),
                )
                .child(
                    div()
                        .h(px(16.))
                        .truncate()
                        .type_style(type_scale::BODY_SMALL)
                        .text_color(scheme.on_surface_variant)
                        .child(detail.into()),
                ),
        )
}

/// The height of what [`described`] returns.
const DESCRIBED_HEIGHT: Pixels = px(52.);

/// What the chassis of the computer looks like.
fn machine_icon(system: Option<&SystemSnapshot>) -> &'static str {
    use monitor_core::Chassis;
    match system.and_then(|system| system.info.chassis) {
        Some(Chassis::Laptop) => monitor_design::LAPTOP_ICON,
        Some(Chassis::Tablet) => "smartphone",
        Some(Chassis::Server) => "layers",
        Some(Chassis::VirtualMachine) => "box",
        Some(Chassis::Desktop) | None => "monitor",
    }
}

const MACHINE_SHAPE: ShapeName = ShapeName::Cookie12;

#[cfg(test)]
mod tests;
