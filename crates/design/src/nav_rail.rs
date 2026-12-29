use std::{f32::consts::FRAC_PI_2, rc::Rc};

use gpui::{
    AnyElement, App, Corners, Div, ElementId, Hsla, IntoElement, MouseButton, Pixels, Point,
    RenderOnce, SharedString, Stateful, Window, canvas, div, prelude::*, px,
};
use gpui_m3::{
    Icon, RailItem, Scheme, Spring, Theme, Tooltip, corner,
    interaction::{interactive, keyboard_focus, state_layer, use_interaction},
    motion::{Expand, animate_f32, animate_on_activate, expand, key},
    theme::{
        alpha,
        type_scale::{self, TypeScaleExt},
    },
};

use crate::{ChartStyle, Series, Sparkline, TabularNumbers, Track};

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

/// A machine group shown in [`NavRail`]. `selected` marks the active machine, while `expanded`
/// controls whether its destinations are shown. Give it those even while it is not expanded: they are
/// still seen while they leave.
pub struct NavMachine {
    pub id: SharedString,
    pub label: SharedString,
    pub icon: &'static str,
    pub selected: bool,
    pub expanded: bool,
    pub status_color: Option<Hsla>,
    /// Whether it has the menu of [`NavRail::on_machine_menu`].
    pub has_menu: bool,
    pub destinations: Vec<Destination>,
}

type OnClick = Box<dyn Fn(&mut Window, &mut App)>;
/// With the ID of the machine and the index of its destination.
type OnSelect = Rc<dyn Fn(SharedString, usize, &mut Window, &mut App)>;
type OnSelectMachine = Rc<dyn Fn(SharedString, &mut Window, &mut App)>;
type OnMachineMenu = Rc<dyn Fn(SharedString, Point<Pixels>, &mut Window, &mut App)>;
type OnContextMenu = Rc<dyn Fn(SharedString, usize, Point<Pixels>, &mut Window, &mut App)>;

/// Vertical navigation, drawn on the window's own background, with a pill behind each selected
/// destination. If the window is not tall enough for all of them, they scroll.
///
/// Collapsed, it has an icon over each label. Expanded, it has a line for each destination, with its
/// preview if it has one.
#[derive(IntoElement)]
pub struct NavRail {
    pinned: Vec<Destination>,
    machines: Vec<NavMachine>,
    expanded: bool,
    on_select: OnSelect,
    on_select_machine: OnSelectMachine,
    on_machine_menu: Option<OnMachineMenu>,
    on_context_menu: Option<OnContextMenu>,
    header: Option<AnyElement>,
    header_trailing: Option<AnyElement>,
    footer: Option<AnyElement>,
    list_footer: Option<AnyElement>,
}

impl NavRail {
    /// Collapsed.
    pub const WIDTH: Pixels = px(88.);
    /// Fits "1023.9 MiB/s" next to a chart.
    pub const EXPANDED_WIDTH: Pixels = px(240.);
    /// How far the destinations are set in from their machine, so that it is clear whose they are.
    const INDENT: Pixels = px(20.);
    const ROW_PADDING: Pixels = px(6.);
    const CHEVRON_SIZE: Pixels = px(14.);
    /// The line that ties the destinations to their machine, under the middle of its chevron.
    const GUIDE_WIDTH: Pixels = px(2.);
    const GUIDE_LEFT: Pixels = px(12.);
    /// What callbacks get in place of the ID of a machine for the destinations of [`Self::pinned`].
    pub const PINNED: &'static str = "pinned";

    pub fn new(
        destinations: impl IntoIterator<Item = Destination>,
        on_select: impl Fn(usize, &mut Window, &mut App) + 'static,
    ) -> Self {
        Self::machines(
            [NavMachine {
                id: "default".into(),
                label: "".into(),
                icon: "monitor",
                selected: true,
                expanded: true,
                status_color: None,
                has_menu: false,
                destinations: destinations.into_iter().collect(),
            }],
            |_, _, _| {},
            move |_, index, window, cx| on_select(index, window, cx),
        )
    }

    pub fn machines(
        machines: impl IntoIterator<Item = NavMachine>,
        on_select_machine: impl Fn(SharedString, &mut Window, &mut App) + 'static,
        on_select_destination: impl Fn(SharedString, usize, &mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            pinned: Vec::new(),
            machines: machines.into_iter().collect(),
            expanded: false,
            on_select: Rc::new(on_select_destination),
            on_select_machine: Rc::new(on_select_machine),
            on_machine_menu: None,
            on_context_menu: None,
            header: None,
            header_trailing: None,
            footer: None,
            list_footer: None,
        }
    }

    /// Destinations above the machines, as they belong to none of them.
    pub fn pinned(mut self, destinations: impl IntoIterator<Item = Destination>) -> Self {
        self.pinned = destinations.into_iter().collect();
        self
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

    /// Opens the menu of a machine, with where in the window it was asked for.
    pub fn on_machine_menu(
        mut self,
        on_machine_menu: impl Fn(SharedString, Point<Pixels>, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_machine_menu = Some(Rc::new(on_machine_menu));
        self
    }

    /// Runs on a right click on a destination, with where in the window it was.
    pub fn on_context_menu(
        mut self,
        on_context_menu: impl Fn(SharedString, usize, Point<Pixels>, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_context_menu = Some(Rc::new(on_context_menu));
        self
    }

    /// An element pinned to the top of the rail. It stays in place when the rail expands.
    pub fn header(mut self, header: impl IntoElement) -> Self {
        self.header = Some(header.into_any_element());
        self
    }

    /// Shown at the far right of the header row when expanded.
    pub fn header_trailing(mut self, trailing: impl IntoElement) -> Self {
        self.header_trailing = Some(trailing.into_any_element());
        self
    }

    /// An element rendered inside the scrolling list after all machines and destinations.
    pub fn list_footer(mut self, footer: impl IntoElement) -> Self {
        self.list_footer = Some(footer.into_any_element());
        self
    }

    /// An element pinned to the bottom of the rail.
    pub fn footer(mut self, footer: impl IntoElement) -> Self {
        self.footer = Some(footer.into_any_element());
        self
    }
}

impl NavRail {
    /// A machine and, while it is expanded, its destinations.
    fn group(
        &self,
        mut machine: NavMachine,
        header: Option<AnyElement>,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let scheme = *Theme::of(cx);
        let id = ElementId::from(machine.id.clone());
        let destinations = std::mem::take(&mut machine.destinations);
        let is_nested = self.expanded && header.is_some();
        let selection = animate_f32(
            key(&id, "selection"),
            Spring::EFFECTS,
            if machine.selected { 1. } else { 0. },
            window,
            cx,
        )
        .clamp(0., 1.);
        let destinations = self.destinations(&machine, destinations, is_nested, window, cx);
        let group = div()
            // Every machine has the same destinations, so their IDs need this one around them.
            .id(id)
            .w_full()
            .flex()
            .flex_col()
            .items_center()
            .when(is_nested, |group| {
                group
                    .rounded(corner::L)
                    .bg(alpha(scheme.surface_container, selection))
            })
            .children(header)
            .children(destinations);
        div()
            .flex_none()
            .w_full()
            .when(self.expanded, |place| place.px(ExpandedItem::MARGIN))
            .child(group)
            .into_any_element()
    }

    /// The destinations of a machine at the height they have now, or nothing if they are hidden.
    fn destinations(
        &self,
        machine: &NavMachine,
        destinations: Vec<Destination>,
        is_nested: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        let id = ElementId::from(machine.id.clone());
        let is_open = machine.expanded;
        // As they were in the previous frame.
        let height = window.use_keyed_state(key(&id, "height"), cx, |_, _| px(0.));
        let measured = *height.read(cx);
        let expand = expand(
            key(&id, "expand"),
            is_open,
            measured,
            Spring::SPATIAL,
            window,
            cx,
        );
        if expand == Expand::Hidden {
            return None;
        }
        let measure = canvas(
            move |bounds, _, cx| height.update(cx, |height, _| *height = bounds.size.height),
            |_, _, _, _| {},
        );
        let scheme = *Theme::of(cx);
        let items = destinations
            .into_iter()
            .enumerate()
            .map(|(index, destination)| self.destination(machine, index, destination));
        let list = div()
            .relative()
            .flex_none()
            .w_full()
            .flex()
            .flex_col()
            .items_center()
            // Collapsed, the items have space of their own.
            .when(self.expanded, |list| list.gap_0p5())
            .when(is_nested, |list| {
                list.pl(Self::INDENT).pr_1().pb_1().child(
                    div()
                        .absolute()
                        .top_0()
                        .bottom_2()
                        .left(Self::GUIDE_LEFT)
                        .w(Self::GUIDE_WIDTH)
                        .rounded_full()
                        .bg(if machine.selected {
                            scheme.primary
                        } else {
                            scheme.outline_variant
                        }),
                )
            })
            .children(items)
            .child(measure.absolute().size_full())
            // What leaves must not get in the way.
            .when(!is_open, |list| {
                list.child(div().absolute().inset_0().occlude())
            });
        let place = div().flex_none().w_full();
        let place = match expand {
            Expand::Clipped(height) => place.h(height).overflow_hidden(),
            Expand::Natural | Expand::Hidden => place,
        };
        Some(place.child(list).into_any_element())
    }

    fn destination(&self, machine: &NavMachine, index: usize, destination: Destination) -> Div {
        let on_select = self.on_select.clone();
        let id = machine.id.clone();
        let label = destination.label;
        let selector = if machine.selected {
            format!("destination-{label}")
        } else {
            format!("destination-{id}-{label}")
        };
        let item = if self.expanded {
            ExpandedItem {
                id: ("expanded-destination", index).into(),
                destination,
                on_select: Box::new(move |window, cx| on_select(id.clone(), index, window, cx)),
            }
            .into_any_element()
        } else {
            RailItem::new(("destination", index), destination.icon, label)
                .selected(destination.selected)
                .on_click(move |_, window, cx| on_select(id.clone(), index, window, cx))
                .into_any_element()
        };
        div()
            .flex_none()
            .when(self.expanded, |place| place.w_full())
            // Not of one that leaves.
            .when(machine.expanded, |place| place.debug_selector(|| selector))
            .child(item)
            .when_some(self.on_context_menu.clone(), |item, on_context_menu| {
                let id = machine.id.clone();
                item.on_mouse_down(MouseButton::Right, move |event, window, cx| {
                    on_context_menu(id.clone(), index, event.position, window, cx);
                })
            })
    }

    /// The name of a machine in the expanded rail. Its destinations hang from the chevron.
    fn machine_row(&self, machine: &NavMachine, window: &mut Window, cx: &mut App) -> AnyElement {
        let scheme = *Theme::of(cx);
        let id = &machine.id;
        let turn = animate_f32(
            key(&id.clone().into(), "chevron"),
            Spring::SPATIAL_FAST,
            if machine.expanded { FRAC_PI_2 } else { 0. },
            window,
            cx,
        );
        let chevron = Icon::new("chevron-right")
            .size(Self::CHEVRON_SIZE)
            .color(scheme.on_surface_variant)
            .rotate(turn);
        let state = if machine.expanded { "open" } else { "closed" };
        let (text, accent) = if machine.selected {
            (scheme.on_surface, scheme.primary)
        } else {
            (scheme.on_surface_variant, scheme.on_surface_variant)
        };
        let select = self.on_select_machine.clone();
        let select_id = id.clone();
        let row = div()
            .id("machine")
            .debug_selector(|| format!("server-{id}"))
            .flex_none()
            .w_full()
            .h(px(36.))
            .pl(Self::ROW_PADDING)
            .pr_1()
            .rounded(corner::L)
            .flex()
            .items_center()
            .gap_1p5()
            .cursor_pointer()
            .text_color(text)
            .hover(|style| style.bg(alpha(scheme.on_surface, 0.08)))
            .on_click(move |_, window, cx| select(select_id.clone(), window, cx))
            .child(
                div()
                    .flex_none()
                    .debug_selector(|| format!("server-{state}-{id}"))
                    .child(chevron),
            )
            .child(Icon::new(machine.icon).size(px(16.)).color(accent))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .type_style(type_scale::LABEL_LARGE)
                    .child(machine.label.clone()),
            )
            .children(status_dot(machine))
            .children(self.menu_button(machine, &scheme));
        self.with_machine_menu(row, machine).into_any_element()
    }

    /// The name of a machine in the collapsed rail.
    fn machine_pill(&self, machine: &NavMachine, width: Pixels, cx: &App) -> AnyElement {
        let scheme = *Theme::of(cx);
        let select = self.on_select_machine.clone();
        let select_id = machine.id.clone();
        let pill = div()
            .id("machine")
            .debug_selector(|| format!("server-{}", machine.id))
            .flex_none()
            .w(width)
            .h(px(22.))
            .px_1p5()
            .rounded(corner::FULL)
            .flex()
            .items_center()
            .justify_center()
            .gap_1()
            .cursor_pointer()
            .text_color(if machine.selected {
                scheme.on_surface
            } else {
                scheme.on_surface_variant
            })
            .when(machine.selected, |pill| {
                pill.bg(scheme.surface_container_highest)
            })
            .hover(|style| style.bg(alpha(scheme.on_surface, 0.08)))
            .on_click(move |_, window, cx| select(select_id.clone(), window, cx))
            .children(status_dot(machine))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .type_style(type_scale::LABEL_SMALL)
                    .child(machine.label.clone()),
            );
        self.with_machine_menu(pill, machine).into_any_element()
    }

    /// Opens the menu of a machine that has one. A right click on the machine does the same.
    fn menu_button(&self, machine: &NavMachine, scheme: &Scheme) -> Option<Div> {
        let open = self.on_machine_menu.clone().filter(|_| machine.has_menu)?;
        let id = machine.id.clone();
        let layer = alpha(scheme.on_surface, 0.12);
        let button = div()
            .id("machine-menu")
            .tooltip(Tooltip::text("Machine options"))
            .p_1()
            .rounded(corner::S)
            .hover(move |style| style.bg(layer))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(move |event, window, cx| {
                cx.stop_propagation();
                open(id.clone(), event.position(), window, cx);
            })
            .child(
                Icon::new("more")
                    .size(px(16.))
                    .color(scheme.on_surface_variant),
            );
        let selector = format!("server-menu-{}", machine.id);
        Some(div().flex_none().debug_selector(|| selector).child(button))
    }

    fn with_machine_menu(&self, item: Stateful<Div>, machine: &NavMachine) -> Stateful<Div> {
        let open = self.on_machine_menu.clone().filter(|_| machine.has_menu);
        let id = machine.id.clone();
        item.when_some(open, |item, open| {
            item.on_mouse_down(MouseButton::Right, move |event, window, cx| {
                open(id.clone(), event.position, window, cx);
            })
        })
    }
}

fn status_dot(machine: &NavMachine) -> Option<Div> {
    let color = machine.status_color?;
    Some(div().flex_none().size(px(6.)).rounded_full().bg(color))
}

impl RenderOnce for NavRail {
    fn render(mut self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let expanded = self.expanded;
        let machines = std::mem::take(&mut self.machines);
        let has_names = machines.iter().any(|machine| !machine.label.is_empty());
        // Next to the header, it does not take the height of a page.
        let is_name_in_header = !expanded && has_names && machines.len() == 1;
        let mut name_in_header = None;
        let mut groups = Vec::with_capacity(machines.len() + 1);
        let pinned = std::mem::take(&mut self.pinned);
        if !pinned.is_empty() {
            let group = NavMachine {
                id: Self::PINNED.into(),
                label: SharedString::default(),
                icon: "",
                selected: true,
                expanded: true,
                status_color: None,
                has_menu: false,
                destinations: pinned,
            };
            groups.push(self.group(group, None, window, cx));
        }
        for machine in machines {
            let name = if !has_names {
                None
            } else if expanded {
                Some(self.machine_row(&machine, window, cx))
            } else if is_name_in_header {
                name_in_header = Some(self.machine_pill(&machine, px(44.), cx));
                None
            } else {
                Some(self.machine_pill(&machine, px(76.), cx))
            };
            groups.push(self.group(machine, name, window, cx));
        }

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
                    .flex()
                    .items_center()
                    .justify_between()
                    .when(expanded, |header| header.pb_1().pr_2())
                    .child(
                        div()
                            .when(!is_name_in_header, |box_| box_.w(NavRail::WIDTH))
                            .when(is_name_in_header, |box_| box_.flex_1().gap_0p5().px_1())
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(header)
                            .children(name_in_header),
                    )
                    .when(expanded, |row| row.children(self.header_trailing))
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
                    .when(expanded, |list| list.gap_0p5())
                    .children(groups)
                    .children(self.list_footer),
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
    on_select: OnClick,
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
        let on_select = self.on_select;
        keyboard_focus(item, &self.id, corners, false, window, cx)
            .on_click(move |_, window, cx| on_select(window, cx))
    }
}

/// Something as wide as a chart, and the texts next to it.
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
    style: ChartStyle,
}

impl RailPreview {
    const GAP: Pixels = px(12.);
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
            style: ChartStyle::Automatic,
        }
    }

    /// How the chart is drawn.
    pub fn style(mut self, style: ChartStyle) -> Self {
        self.style = style;
        self
    }
}

impl RenderOnce for RailPreview {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let scheme = Theme::of(cx);
        // Unlike the large charts, it may lie on the pill of a selected destination.
        let style = self.style;
        let chart = div()
            .size_full()
            .p(Self::CHART_PADDING)
            .rounded(corner::S)
            .border_1()
            .border_color(scheme.outline_variant)
            .bg(scheme.surface_container_lowest)
            .children(self.track.map(|track| {
                Sparkline::new("preview", [track], self.capacity)
                    .style(style)
                    .still()
            }));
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
    fn the_guide_hangs_from_the_middle_of_the_chevron() {
        let chevron = NavRail::ROW_PADDING + NavRail::CHEVRON_SIZE / 2.;
        assert_eq!(NavRail::GUIDE_LEFT + NavRail::GUIDE_WIDTH / 2., chevron);
        assert!(NavRail::GUIDE_LEFT + NavRail::GUIDE_WIDTH < NavRail::INDENT);
    }
}
