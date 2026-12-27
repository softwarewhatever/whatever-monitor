//! What the pages have in common. Each one must work at any width, since two may share the window.

use std::cmp::Ordering;

use gpui::{
    AnyElement, AnyView, App, ContainerQuery, Context, Div, IntoElement, Pixels, SharedString,
    Size, StyleRefinement, container_query, div, prelude::*, px,
};
use monitor_design::{
    Chip, Connected, DISK_ICON, Emblem, EmblemState, GPU_ICON, IconButton, MEMORY_ICON,
    NETWORK_ICON, SEAM, ShapeName, TILES_ICON, TabularNumbers, Theme, TypeScaleExt, corner,
    last_span, type_scale,
};

use super::{
    apps::AppsPage,
    board::BoardPage,
    cpu::{self, CpuPage},
    disks::{DiskChart, DisksPage},
    docker::DockerPage,
    failures::FailuresPage,
    gpu::{GpuChart, GpuPage},
    memory::{MemoryChart, MemoryPage},
    network::{NetworkChart, NetworkPage},
    processes::ProcessesPage,
    sidebar::{PagePreview, Summary},
    source_chart,
    sources::SourcesPage,
    system::SystemPage,
};
use crate::{config::AppConfig, hub::Hub, layout::Page};

impl Page {
    pub fn label(self) -> &'static str {
        match self {
            Self::System => "System",
            Self::Expressiveness => "Expressiveness",
            Self::Cpu => "CPU",
            Self::Memory => "Memory",
            Self::Gpu => "GPU",
            Self::Disks => "Disks",
            Self::Network => "Network",
            Self::Apps => "Apps",
            Self::Processes => "Processes",
            Self::Docker => "Docker",
            Self::Sources => "Sources",
            Self::Failures => "Failures",
        }
    }

    /// For the collapsed sidebar, where a longer word would break in two.
    pub fn rail_label(self) -> &'static str {
        match self {
            Self::Expressiveness => "Expressive",
            _ => self.label(),
        }
    }

    pub fn icon(self) -> &'static str {
        match self {
            Self::System => "monitor",
            Self::Expressiveness => TILES_ICON,
            Self::Cpu => "cpu",
            Self::Memory => MEMORY_ICON,
            Self::Gpu => GPU_ICON,
            Self::Disks => DISK_ICON,
            Self::Network => NETWORK_ICON,
            Self::Apps => "blocks",
            Self::Processes => "layers",
            Self::Docker => "box",
            Self::Sources => "plug",
            Self::Failures => "alert",
        }
    }

    /// What its emblem looks like while all is calm.
    pub fn shape(self) -> ShapeName {
        match self {
            Self::System => ShapeName::Cookie12,
            Self::Expressiveness => ShapeName::Sunny,
            Self::Cpu => ShapeName::Cookie4,
            Self::Memory => ShapeName::Clover4,
            Self::Gpu => ShapeName::Gem,
            Self::Disks => ShapeName::Cookie6,
            Self::Network => ShapeName::Puffy,
            Self::Apps => ShapeName::Flower,
            Self::Processes => ShapeName::Pentagon,
            Self::Docker => ShapeName::Clover8,
            Self::Sources => ShapeName::Cookie7,
            Self::Failures => ShapeName::Cookie9,
        }
    }

    pub fn build(self, cx: &mut App) -> AnyView {
        match self {
            Self::System => cx.new(SystemPage::new).into(),
            Self::Expressiveness => cx.new(BoardPage::new).into(),
            Self::Cpu => cx.new(CpuPage::new).into(),
            Self::Memory => cx.new(MemoryPage::new).into(),
            Self::Gpu => cx.new(GpuPage::new).into(),
            Self::Disks => cx.new(DisksPage::new).into(),
            Self::Network => cx.new(NetworkPage::new).into(),
            Self::Apps => cx.new(AppsPage::new).into(),
            Self::Processes => cx.new(ProcessesPage::new).into(),
            Self::Docker => cx.new(DockerPage::new).into(),
            Self::Sources => cx.new(SourcesPage::new).into(),
            Self::Failures => cx.new(FailuresPage::new).into(),
        }
    }

    /// Its base chart and reading of any machine, for the expanded sidebar. `None` if it has no chart.
    pub fn preview(self, hub: &Hub, cx: &mut App) -> Option<AnyView> {
        Some(match self {
            Self::Cpu => PagePreview::build(self, cpu::summary, hub, cx),
            Self::Memory => PagePreview::build(self, Summary::of_chart::<MemoryChart>, hub, cx),
            Self::Gpu => PagePreview::build(self, Summary::of_chart::<GpuChart>, hub, cx),
            Self::Disks => PagePreview::build(self, Summary::of_chart::<DiskChart>, hub, cx),
            Self::Network => PagePreview::build(self, Summary::of_chart::<NetworkChart>, hub, cx),
            Self::Sources => PagePreview::build(self, source_chart::summary, hub, cx),
            Self::System
            | Self::Expressiveness
            | Self::Apps
            | Self::Processes
            | Self::Docker
            | Self::Failures => return None,
        })
    }
}

/// Renders a view with `content`, which is given the size the view has.
pub fn adaptive<V: 'static, E: IntoElement + 'static>(
    cx: &Context<V>,
    content: fn(&mut V, Size<Pixels>, &mut Context<V>) -> E,
) -> ContainerQuery {
    let view = cx.entity();
    container_query(move |size, _, cx| view.update(cx, |view, cx| content(view, size, cx)))
}

/// What the top of a page says.
pub struct Heading {
    pub page: Page,
    pub state: EmblemState,
    /// Lines that describe it.
    pub details: Vec<SharedString>,
    /// The main value.
    pub value: Option<AnyElement>,
}

impl Heading {
    /// In a narrower page, the emblem would leave too little room for the texts.
    const MIN_WIDTH_WITH_EMBLEM: Pixels = px(340.);

    /// Next to another page, it also has a button to close this one.
    pub fn element(self, width: Pixels, cx: &App) -> Div {
        let Self {
            page,
            state,
            details,
            value,
        } = self;
        let scheme = Theme::of(cx);
        let is_split = cx.global::<AppConfig>().layout.is_split();
        let title = div()
            .flex()
            .items_center()
            .gap_2()
            // As tall as the main value, so that titles side by side line up without one.
            .min_h(px(40.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .type_style(type_scale::TITLE_LARGE)
                    .text_color(scheme.on_surface)
                    .child(page.label()),
            )
            .children(value)
            .when(is_split, |row| {
                row.child(
                    div()
                        .flex_none()
                        .debug_selector(|| format!("close-{}", page.label()))
                        .child(IconButton::new("close", "x").tooltip("Close").on_click(
                            move |_, _, cx| {
                                AppConfig::update(cx, |app| app.layout.close(page));
                            },
                        )),
                )
            });
        let details = details.into_iter().map(|line| {
            div()
                .truncate()
                .type_style(type_scale::BODY_SMALL)
                .text_color(scheme.on_surface_variant)
                .child(line)
        });
        div()
            .flex()
            .flex_none()
            .gap_4()
            .when(width >= Self::MIN_WIDTH_WITH_EMBLEM, |heading| {
                heading.child(
                    div()
                        .debug_selector(|| format!("emblem-{}", page.label()))
                        .flex_none()
                        .pt_1()
                        .child(Emblem::new("emblem", page.icon(), page.shape()).measured(state)),
                )
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(title)
                    .children(details),
            )
    }
}

/// The style of a page's main value.
pub fn reading(cx: &App) -> Div {
    div()
        .type_emphasized(type_scale::HEADLINE_LARGE)
        .tabular_numbers()
        .text_color(Theme::of(cx).primary)
}

/// Secondary readings, each a small label over its value, as tiles that make up one piece. There are
/// as many columns of at least `min_column` as fit in `width`.
pub fn detail_tiles<L: IntoElement>(
    details: Vec<(L, SharedString)>,
    width: Pixels,
    min_column: Pixels,
    cx: &App,
) -> Div {
    const MAX_COLUMNS: usize = 4;
    let columns = ((width / min_column) as usize).clamp(1, MAX_COLUMNS);
    let count = details.len();
    let scheme = Theme::of(cx);
    div()
        .flex_none()
        .grid()
        .grid_cols(columns as u16)
        .gap(SEAM)
        .children(
            details
                .into_iter()
                .enumerate()
                .map(|(index, (label, value))| {
                    div()
                        .min_w_0()
                        .px(px(10.))
                        .py_2()
                        .bg(scheme.surface_container_high)
                        .connected(index, count, columns)
                        .when(index + 1 == count, |tile| {
                            tile.col_span(last_span(count, columns) as u16)
                        })
                        .child(
                            div()
                                .truncate()
                                .type_style(type_scale::BODY_SMALL)
                                .text_color(scheme.on_surface_variant)
                                .child(label),
                        )
                        .child(
                            div()
                                .truncate()
                                .type_emphasized(type_scale::TITLE_SMALL)
                                .tabular_numbers()
                                .text_color(scheme.on_surface)
                                .child(value),
                        )
                }),
        )
}

/// How far the rows of a list reach beyond its texts, for the round corners under the pointer.
pub const ROW_OVERHANG: Pixels = px(12.);

/// The space for a list of [`list_row`]s, whose texts line up with the rest of the page.
pub fn list_area() -> Div {
    div().flex_1().min_h_0().mx(-ROW_OVERHANG)
}

/// A line of a list, with a line above it.
pub fn list_row(row: Div, cx: &App) -> Div {
    row.px(ROW_OVERHANG)
        .border_t_1()
        .border_color(Theme::of(cx).outline_variant)
}

/// How a [`list_row`] that can be clicked looks under the pointer.
pub fn pointed_row(style: StyleRefinement, cx: &App) -> StyleRefinement {
    let color = Theme::of(cx).surface_container_highest;
    style.bg(color).border_color(color).rounded(corner::M)
}

/// The order of two names in a list, whatever their case. Without allocating, since it runs for each
/// comparison.
pub fn compare_names(a: &str, b: &str) -> Ordering {
    fn lowercase(name: &str) -> impl Iterator<Item = char> {
        name.chars().flat_map(char::to_lowercase)
    }
    lowercase(a).cmp(lowercase(b))
}

/// The switches for what a page shows, on as many lines as they need.
pub fn toggles(toggles: impl IntoIterator<Item = Div>) -> Div {
    div()
        .flex()
        .flex_none()
        .flex_wrap()
        .gap_2()
        .children(toggles)
}

/// Shows whether something is on, and turns it on or off in the config with `set`.
pub fn toggle(label: &'static str, on: bool, set: fn(&mut AppConfig, bool)) -> Div {
    div()
        .flex_none()
        .debug_selector(|| format!("toggle-{label}"))
        .child(
            Chip::new(label, label)
                .filter(on)
                .on_click(move |_, _, cx| AppConfig::update(cx, |app| set(app, !on))),
        )
}

#[cfg(test)]
mod tests {
    use gpui::{TestAppContext, size};

    use super::*;
    use crate::views::{RootView, testing::fake_app};

    #[gpui::test]
    fn every_page_has_an_emblem_where_there_is_room(cx: &mut TestAppContext) {
        let _app = cx.update(fake_app);
        let (_root, cx) = cx.add_window_view(RootView::new);
        for page in Page::ALL {
            cx.update(|_, cx| AppConfig::update(cx, |app| app.layout.show_alone(page)));
            let selector: &'static str = format!("emblem-{}", page.label()).leak();
            for (width, is_shown) in [(1000., true), (420., false)] {
                cx.simulate_resize(size(px(width), px(800.)));
                cx.run_until_parked();
                assert_eq!(cx.debug_bounds(selector).is_some(), is_shown, "{selector}");
            }
        }
    }
}
