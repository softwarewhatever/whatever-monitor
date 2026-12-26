use std::{f32::consts::PI, rc::Rc};

use gpui::{
    App, ClickEvent, Corners, ElementId, IntoElement, Pixels, RenderOnce, SharedString, Window,
    div, prelude::*, px,
};
use gpui_m3::{
    Icon, Spring, Theme, corner,
    interaction::{interactive, keyboard_focus, state_layer, use_interaction},
    motion::{animate_f32, key},
};

type OnClick = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// The title of a table's column, which orders the table by that column. An arrow shows whether it
/// does, and which way.
///
/// Its text lines up with the column's values: the space around it goes into the gap between the
/// columns, so leave at least twice [`SortButton::OVERHANG`].
#[derive(IntoElement)]
pub struct SortButton {
    id: ElementId,
    label: SharedString,
    descending: Option<bool>,
    align_end: bool,
    on_click: Option<OnClick>,
}

impl SortButton {
    /// How far it reaches beyond its column on each side.
    pub const OVERHANG: Pixels = px(6.);
    const HEIGHT: Pixels = px(28.);

    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            descending: None,
            align_end: false,
            on_click: None,
        }
    }

    /// Whether the order is descending, or `None` if the table is ordered by something else.
    pub fn descending(mut self, descending: Option<bool>) -> Self {
        self.descending = descending;
        self
    }

    /// For a column whose values are aligned to the right.
    pub fn align_end(mut self) -> Self {
        self.align_end = true;
        self
    }

    pub fn on_click(
        mut self,
        on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click = Some(Rc::new(on_click));
        self
    }
}

impl RenderOnce for SortButton {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let scheme = *Theme::of(cx);
        let color = match self.descending {
            Some(_) => scheme.primary,
            None => scheme.on_surface_variant,
        };
        // The asset points up.
        let rotation = animate_f32(
            key(&self.id, "arrow"),
            Spring::SPATIAL_FAST,
            if self.descending == Some(true) {
                PI
            } else {
                0.
            },
            window,
            cx,
        );
        let radii = Corners::all(corner::S);
        let state = use_interaction(&self.id, window, cx);
        let layer = state_layer(&self.id, &state, radii, color, window, cx);
        let button = div()
            .id(self.id.clone())
            .debug_selector(|| format!("sort-{}", self.label))
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .gap_1()
            .h(Self::HEIGHT)
            .mx(-Self::OVERHANG)
            .px(Self::OVERHANG)
            .rounded(corner::S)
            .text_color(color)
            .child(layer)
            .child(self.label)
            .children(
                self.descending
                    .map(|_| Icon::new("up").size(px(14.)).color(color).rotate(rotation)),
            )
            // The arrow goes on the inner side, so that the label stays above the values.
            .when(self.align_end, |button| button.flex_row_reverse());
        let button = interactive(button, &state, true, true);
        let button = keyboard_focus(button, &self.id, radii, false, window, cx);
        div()
            .flex()
            .when(self.align_end, |cell| cell.justify_end())
            .child(button.when_some(self.on_click, |button, on_click| {
                button.on_click(move |event, window, cx| on_click(event, window, cx))
            }))
    }
}
