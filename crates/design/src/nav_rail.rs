use std::rc::Rc;

use gpui::{
    AnyElement, App, IntoElement, MouseButton, Pixels, Point, RenderOnce, Window, div, prelude::*,
    px,
};
use gpui_m3::RailItem;

#[derive(Debug, Clone)]
pub struct Destination {
    pub label: &'static str,
    /// Name of a `gpui-m3` icon.
    pub icon: &'static str,
    /// More than one may be, when several are shown at once.
    pub selected: bool,
}

type OnSelect = Rc<dyn Fn(usize, &mut Window, &mut App)>;
type OnContextMenu = Rc<dyn Fn(usize, Point<Pixels>, &mut Window, &mut App)>;

/// Vertical navigation, drawn on the window's own background, with a pill behind each selected
/// destination. If the window is not tall enough for all of them, they scroll.
#[derive(IntoElement)]
pub struct NavRail {
    destinations: Vec<Destination>,
    on_select: OnSelect,
    on_context_menu: Option<OnContextMenu>,
    footer: Option<AnyElement>,
}

impl NavRail {
    pub const WIDTH: Pixels = px(88.);

    pub fn new(
        destinations: impl IntoIterator<Item = Destination>,
        on_select: impl Fn(usize, &mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            destinations: destinations.into_iter().collect(),
            on_select: Rc::new(on_select),
            on_context_menu: None,
            footer: None,
        }
    }

    /// Runs on a right click on a destination, with where in the window it was.
    pub fn on_context_menu(
        mut self,
        on_context_menu: impl Fn(usize, Point<Pixels>, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_context_menu = Some(Rc::new(on_context_menu));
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
        div()
            .flex()
            .flex_none()
            .flex_col()
            .items_center()
            .gap_2()
            .w(NavRail::WIDTH)
            .h_full()
            .py_2()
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
                    .gap_0p5()
                    .children(self.destinations.into_iter().enumerate().map(
                        |(index, destination)| {
                            let on_select = self.on_select.clone();
                            let item = RailItem::new(
                                ("destination", index),
                                destination.icon,
                                destination.label,
                            )
                            .selected(destination.selected)
                            .on_click(move |_, window, cx| on_select(index, window, cx));
                            div()
                                .flex_none()
                                .debug_selector(|| format!("destination-{}", destination.label))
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
            .children(self.footer)
    }
}
