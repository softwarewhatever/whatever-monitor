use std::rc::Rc;

use gpui::{
    AnyElement, App, Corners, Div, ElementId, IntoElement, MouseButton, Pixels, Point, RenderOnce,
    SharedString, Window, div, prelude::*, px,
};
use gpui_m3::{
    Icon, RailItem, Spring, Theme, corner,
    interaction::{interactive, keyboard_focus, state_layer, use_interaction},
    motion::{animate_on_activate, key},
    theme::{
        alpha,
        type_scale::{self, TypeScaleExt},
    },
};

use crate::{Series, Sparkline, TabularNumbers, Track};

pub struct Destination {
    pub label: &'static str,
    /// Name of a `gpui-m3` icon.
    pub icon: &'static str,
    /// More than one may be, when several are shown at once.
    pub selected: bool,
    /// Takes the place of the icon and the label while the rail is expanded: a [`RailPreview`], or
    /// a view of one.
    pub preview: Option<AnyElement>,
}

type OnSelect = Rc<dyn Fn(usize, &mut Window, &mut App)>;
type OnContextMenu = Rc<dyn Fn(usize, Point<Pixels>, &mut Window, &mut App)>;

/// Vertical navigation, drawn on the window's own background, with a pill behind each selected
/// destination. If the window is not tall enough for all of them, they scroll.
///
/// Collapsed, it has an icon over each label. Expanded, it has a line for each destination, with its
/// preview if it has one.
#[derive(IntoElement)]
pub struct NavRail {
    destinations: Vec<Destination>,
    expanded: bool,
    on_select: OnSelect,
    on_context_menu: Option<OnContextMenu>,
    header: Option<AnyElement>,
    footer: Option<AnyElement>,
}

impl NavRail {
    /// Collapsed. Also where the labels start when it is expanded.
    pub const WIDTH: Pixels = px(88.);
    /// Fits "1023.9 MiB/s" next to a chart.
    pub const EXPANDED_WIDTH: Pixels = px(224.);

    pub fn new(
        destinations: impl IntoIterator<Item = Destination>,
        on_select: impl Fn(usize, &mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            destinations: destinations.into_iter().collect(),
            expanded: false,
            on_select: Rc::new(on_select),
            on_context_menu: None,
            header: None,
            footer: None,
        }
    }

    pub fn width(expanded: bool) -> Pixels {
        if expanded {
            Self::EXPANDED_WIDTH
        } else {
            Self::WIDTH
        }
    }

    pub fn expanded(mut self, expanded: bool) -> Self {
        self.expanded = expanded;
        self
    }

    /// Runs on a right click on a destination, with where in the window it was.
    pub fn on_context_menu(
        mut self,
        on_context_menu: impl Fn(usize, Point<Pixels>, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_context_menu = Some(Rc::new(on_context_menu));
        self
    }

    /// An element pinned to the top of the rail. It stays in place when the rail expands.
    pub fn header(mut self, header: impl IntoElement) -> Self {
        self.header = Some(header.into_any_element());
        self
    }

    /// An element pinned to the bottom of the rail.
    pub fn footer(mut self, footer: impl IntoElement) -> Self {
        self.footer = Some(footer.into_any_element());
        self
    }
}

impl RenderOnce for NavRail {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let expanded = self.expanded;
        div()
            .flex()
            .flex_none()
            .flex_col()
            .items_center()
            .w(NavRail::width(expanded))
            .h_full()
            .py_1()
            .children(self.header.map(|header| {
                div()
                    .flex_none()
                    .w_full()
                    .when(expanded, |header| header.pb_1())
                    .child(
                        div()
                            .w(NavRail::WIDTH)
                            .flex()
                            .justify_center()
                            .child(header),
                    )
            }))
            .child(
                div()
                    .id("destinations")
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .items_center()
                    // Collapsed, the items have space of their own.
                    .when(expanded, |list| list.gap_0p5())
                    .children(self.destinations.into_iter().enumerate().map(
                        |(index, destination)| {
                            let on_select = self.on_select.clone();
                            let label = destination.label;
                            let item = if expanded {
                                ExpandedItem {
                                    id: ("expanded-destination", index).into(),
                                    destination,
                                    index,
                                    on_select,
                                }
                                .into_any_element()
                            } else {
                                RailItem::new(("destination", index), destination.icon, label)
                                    .selected(destination.selected)
                                    .on_click(move |_, window, cx| on_select(index, window, cx))
                                    .into_any_element()
                            };
                            div()
                                .flex_none()
                                .when(expanded, |place| place.w_full().px(ExpandedItem::MARGIN))
                                .debug_selector(|| format!("destination-{label}"))
                                .child(item)
                                .when_some(self.on_context_menu.clone(), |item, on_context_menu| {
                                    item.on_mouse_down(
                                        MouseButton::Right,
                                        move |event, window, cx| {
                                            on_context_menu(index, event.position, window, cx);
                                        },
                                    )
                                })
                        },
                    )),
            )
            .children(
                self.footer
                    .map(|footer| div().flex_none().w_full().pt_2().child(footer)),
            )
    }
}

/// A line of the expanded rail. `gpui-m3` has a `NavItem`, but only for one line of text.
#[derive(IntoElement)]
struct ExpandedItem {
    id: ElementId,
    destination: Destination,
    index: usize,
    on_select: OnSelect,
}

impl ExpandedItem {
    /// On each side of the pill, and inside it.
    const MARGIN: Pixels = px(8.);
    const PADDING: Pixels = px(4.);
    const HEIGHT: Pixels = px(44.);
    const PREVIEW_HEIGHT: Pixels = px(52.);
}

impl RenderOnce for ExpandedItem {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let scheme = *Theme::of(cx);
        let Destination {
            label,
            icon,
            selected,
            preview,
        } = self.destination;
        let color = if selected {
            scheme.on_secondary_container
        } else {
            scheme.on_surface_variant
        };
        let height = if preview.is_some() {
            Self::PREVIEW_HEIGHT
        } else {
            Self::HEIGHT
        };
        let corners = Corners::all(corner::L);
        let state = use_interaction(&self.id, window, cx);
        let layer = state_layer(&self.id, &state, corners, scheme.on_surface, window, cx);
        let [opacity] = animate_on_activate(
            key(&self.id, "pill"),
            Spring::EFFECTS,
            selected,
            [0.],
            [1.],
            window,
            cx,
        );
        let content = preview.unwrap_or_else(|| {
            let icon = Icon::new(icon).size(px(20.)).color(color);
            line(icon, title(label)).into_any_element()
        });
        let item = div()
            .id(self.id.clone())
            .relative()
            .w_full()
            .h(height)
            .p(Self::PADDING)
            .rounded(corner::L)
            .text_color(color)
            .when(selected, |item| {
                item.bg(alpha(scheme.secondary_container, opacity.clamp(0., 1.)))
            })
            .child(layer)
            .child(content);
        let item = interactive(item, &state, true, true);
        let (index, on_select) = (self.index, self.on_select);
        keyboard_focus(item, &self.id, corners, false, window, cx)
            .on_click(move |_, window, cx| on_select(index, window, cx))
    }
}

/// Something as wide as a chart, and the texts next to it, which start where the collapsed rail ends.
fn line(leading: impl IntoElement, texts: impl IntoElement) -> Div {
    div()
        .size_full()
        .flex()
        .items_center()
        .gap(RailPreview::GAP)
        .child(
            div()
                .flex_none()
                .w(RailPreview::CHART_WIDTH)
                .h_full()
                .flex()
                .items_center()
                .justify_center()
                .child(leading),
        )
        .child(div().flex_1().min_w_0().child(texts))
}

fn title(label: &'static str) -> Div {
    div()
        .truncate()
        .type_style(type_scale::LABEL_LARGE)
        .child(label)
}

/// What the expanded rail shows of a destination that measures something: a small chart, its name
/// and its latest reading. It takes its text color from the rail.
#[derive(IntoElement)]
pub struct RailPreview {
    label: &'static str,
    reading: SharedString,
    track: Option<Track>,
    capacity: usize,
}

impl RailPreview {
    const GAP: Pixels = px(12.);
    /// What is left of the collapsed rail's width.
    const CHART_WIDTH: Pixels = px(64.);
    const CHART_PADDING: Pixels = px(3.);

    /// `series` holds the lines and how many samples were ever added to them, of which they keep up
    /// to `capacity`. Without it, the chart is empty.
    pub fn new(
        label: &'static str,
        reading: impl Into<SharedString>,
        series: Option<(Vec<Series>, u64)>,
        capacity: usize,
    ) -> Self {
        Self {
            label,
            reading: reading.into(),
            track: series.map(|(series, end)| Track::new("lines", series, end)),
            capacity,
        }
    }
}

impl RenderOnce for RailPreview {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let scheme = Theme::of(cx);
        // Unlike the large charts, it may lie on the pill of a selected destination.
        let chart = div()
            .size_full()
            .p(Self::CHART_PADDING)
            .rounded(corner::S)
            .border_1()
            .border_color(scheme.outline_variant)
            .bg(scheme.surface_container_lowest)
            .children(
                self.track
                    .map(|track| Sparkline::new("preview", [track], self.capacity).still()),
            );
        let reading = div()
            .truncate()
            .type_style(type_scale::BODY_SMALL)
            .tabular_numbers()
            .child(self.reading);
        line(chart, div().child(title(self.label)).child(reading))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_start_where_the_collapsed_rail_ends() {
        let start = ExpandedItem::MARGIN
            + ExpandedItem::PADDING
            + RailPreview::CHART_WIDTH
            + RailPreview::GAP;
        assert_eq!(start, NavRail::WIDTH);
    }
}
