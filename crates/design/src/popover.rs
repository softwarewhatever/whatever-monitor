use gpui::{
    AnyElement, App, ElementId, IntoElement, ParentElement, Pixels, RenderOnce, Window, div,
    prelude::*, px,
};
use gpui_m3::{
    Spring, Theme, corner,
    motion::{entrance, key},
    theme::Elevation,
};

use crate::WindowFrame;

/// A surface for controls that belong to what was clicked. Unlike a [`Modal`](crate::Modal), the rest
/// stays in sight, so that what they change can be seen. Place it with `context_menu`.
///
/// It scrolls if the window is too short for it, except for its header and footer.
#[derive(IntoElement)]
pub struct Popover {
    id: ElementId,
    width: Pixels,
    header: Option<AnyElement>,
    footer: Option<AnyElement>,
    children: Vec<AnyElement>,
}

impl Popover {
    const PADDING: Pixels = px(16.);
    const MAX_HEIGHT: Pixels = px(560.);
    /// Between it and the window's edges, at least.
    const MARGIN: Pixels = px(16.);
    /// How far it moves when it appears.
    const RISE: Pixels = px(8.);

    pub fn new(id: impl Into<ElementId>, width: Pixels) -> Self {
        Self {
            id: id.into(),
            width,
            header: None,
            footer: None,
            children: Vec::new(),
        }
    }

    /// Stays in sight while the rest scrolls. It is for what changes the rest, such as a search, so
    /// the popover then keeps its height however little is left.
    pub fn header(mut self, header: impl IntoElement) -> Self {
        self.header = Some(header.into_any_element());
        self
    }

    /// Stays in sight too. It is for what grows with each choice: under the rest, it does not move
    /// what may be chosen next.
    pub fn footer(mut self, footer: impl IntoElement) -> Self {
        self.footer = Some(footer.into_any_element());
        self
    }
}

impl ParentElement for Popover {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl RenderOnce for Popover {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let scheme = *Theme::of(cx);
        let fade = entrance(key(&self.id, "fade"), Spring::EFFECTS, 0., window, cx).clamp(0., 1.);
        let rise = entrance(key(&self.id, "rise"), Spring::SPATIAL, 0., window, cx);
        let available = WindowFrame::content_size(window);
        let height = Self::MAX_HEIGHT.min(available.height - Self::MARGIN * 2.);
        div()
            .relative()
            .top(Self::RISE * (1. - rise))
            .w(self.width.min(available.width - Self::MARGIN * 2.))
            .max_h(height)
            .when(self.header.is_some(), |popover| popover.h(height))
            .flex()
            .flex_col()
            .rounded(corner::L)
            .bg(scheme.surface_container_high)
            .shadow(Elevation::Level3.shadow(&scheme))
            .opacity(fade)
            .children(self.header.map(|header| {
                div()
                    .flex_none()
                    .p(Self::PADDING)
                    .border_b_1()
                    .border_color(scheme.outline_variant)
                    .child(header)
            }))
            .child(
                div()
                    .id(self.id)
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p(Self::PADDING)
                    .child(div().flex().flex_col().gap_4().children(self.children)),
            )
            .children(self.footer.map(|footer| {
                div()
                    .flex_none()
                    .p(Self::PADDING)
                    .border_t_1()
                    .border_color(scheme.outline_variant)
                    .child(footer)
            }))
    }
}
