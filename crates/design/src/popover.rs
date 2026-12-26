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
/// It scrolls if the window is too short for it.
#[derive(IntoElement)]
pub struct Popover {
    id: ElementId,
    width: Pixels,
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
            children: Vec::new(),
        }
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
        div()
            .id(self.id)
            .relative()
            .top(Self::RISE * (1. - rise))
            .w(self.width.min(available.width - Self::MARGIN * 2.))
            .max_h(Self::MAX_HEIGHT.min(available.height - Self::MARGIN * 2.))
            .overflow_y_scroll()
            .p(Self::PADDING)
            .rounded(corner::L)
            .bg(scheme.surface_container_high)
            .shadow(Elevation::Level3.shadow(&scheme))
            .opacity(fade)
            .child(div().flex().flex_col().gap_4().children(self.children))
    }
}
