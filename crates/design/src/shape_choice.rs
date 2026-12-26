use std::{f32::consts::PI, rc::Rc};

use gpui::{
    App, Corners, ElementId, Hsla, IntoElement, Pixels, RenderOnce, SharedString, Window, div,
    prelude::*, px,
};
use gpui_m3::{
    ShapeName, Spring, Theme, corner,
    interaction::{interactive, keyboard_focus, state_layer, use_interaction},
    motion::{animate_color, animate_f32, animate_px, key},
    theme::type_scale::{self, TypeScaleExt},
};

use crate::MorphingShape;

type OnChoose = Rc<dyn Fn(&mut Window, &mut App)>;

/// One of several looks to choose from, shown as a shape in its own colors over its name.
///
/// The shape turns and grows under the pointer, and the tile rounds into a pill once chosen.
#[derive(IntoElement)]
pub struct ShapeChoice {
    id: ElementId,
    label: SharedString,
    shape: ShapeName,
    /// Of the shape, and of the dot in its middle.
    colors: [Hsla; 2],
    selected: bool,
    on_choose: Option<OnChoose>,
}

impl ShapeChoice {
    pub const HEIGHT: Pixels = px(64.);
    const SHAPE: Pixels = px(32.);
    const DOT: Pixels = px(12.);

    pub fn new(
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        shape: ShapeName,
        colors: [Hsla; 2],
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            shape,
            colors,
            selected: false,
            on_choose: None,
        }
    }

    pub fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    pub fn on_choose(mut self, on_choose: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_choose = Some(Rc::new(on_choose));
        self
    }
}

impl RenderOnce for ShapeChoice {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let scheme = *Theme::of(cx);
        let id = self.id;
        let state = use_interaction(&id, window, cx);
        let (is_hovered, is_pressed) = {
            let state = state.read(cx);
            (state.hovered, state.pressed)
        };
        let (color, on_color) = if self.selected {
            (scheme.secondary_container, scheme.on_secondary_container)
        } else {
            (scheme.surface_container_highest, scheme.on_surface_variant)
        };
        let radius = if self.selected {
            Self::HEIGHT / 2.
        } else if is_hovered {
            corner::LI
        } else {
            corner::M
        };
        let turn = match (self.selected, is_hovered) {
            (true, _) => PI / 2.,
            (false, true) => PI / 4.,
            (false, false) => 0.,
        };
        let grow = match (is_pressed, is_hovered || self.selected) {
            (true, _) => 0.85,
            (false, true) => 1.12,
            (false, false) => 1.,
        };
        let (effect, fast) = (Spring::EFFECTS, Spring::SPATIAL_FAST);
        let color = animate_color(key(&id, "color"), effect, color, window, cx);
        let on_color = animate_color(key(&id, "on-color"), effect, on_color, window, cx);
        let radius = animate_px(key(&id, "radius"), fast, radius, window, cx).max(px(0.));
        let turn = animate_f32(key(&id, "turn"), Spring::SPATIAL, turn, window, cx);
        let grow = animate_f32(key(&id, "grow"), fast, grow, window, cx);

        let radii = Corners::all(radius);
        let [shape_color, dot_color] = self.colors;
        let layer = state_layer(&id, &state, radii, on_color, window, cx);
        let tile = div()
            .id(id.clone())
            .relative()
            .w_full()
            .h(Self::HEIGHT)
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_1()
            .rounded(radius)
            .bg(color)
            .text_color(on_color)
            .child(layer)
            .child(
                MorphingShape::new(key(&id, "shape"), self.shape, Self::SHAPE, shape_color)
                    .rotate(turn)
                    .scale(grow)
                    .child(div().size(Self::DOT).rounded_full().bg(dot_color)),
            )
            .child(
                div()
                    .max_w_full()
                    .px_1()
                    .truncate()
                    .type_style(type_scale::LABEL_MEDIUM)
                    .child(self.label),
            );
        let tile = interactive(tile, &state, true, true);
        keyboard_focus(tile, &id, radii, false, window, cx)
            .when_some(self.on_choose, |tile, on_choose| {
                tile.on_click(move |_, window, cx| on_choose(window, cx))
            })
    }
}
