use std::f32::consts::PI;

use gpui::{
    App, Bounds, ElementId, Hsla, IntoElement, LineCap, LineJoin, PathBuilder, PathStyle, Pixels,
    Point, RenderOnce, SharedString, StrokeOptions, Window, canvas, div, point, prelude::*, px,
};
use gpui_m3::{
    ShapeName, Spring, Theme,
    motion::{animate_color, key},
    theme::type_scale::{TITLE_LARGE, TypeScaleExt},
};

use crate::{
    EmblemState, MorphingShape, TabularNumbers,
    glide::{SETTLED, glide_sample, is_smooth, until_visible},
    pace::redraw_after,
};

/// How full something is, as a ring in the shape that belongs to it, around its value.
///
/// It reads like a dial: it starts at the top and goes around clockwise. Like in a
/// [`ProgressBar`](crate::ProgressBar), a gap separates what is used from what is left.
#[derive(IntoElement)]
pub struct ShapeGauge {
    id: ElementId,
    shape: ShapeName,
    percent: Option<f32>,
    label: SharedString,
}

impl ShapeGauge {
    pub const SIZE: Pixels = px(112.);
    const STROKE: Pixels = px(7.);
    /// Of the shape inside the ring, compared to the ring.
    const INNER: f32 = 0.74;
    /// Between the ends of the two parts, as a fraction of a turn. The round ends need most of it.
    const GAP: f32 = 0.035;

    /// Without `percent`, nothing was measured, and the ring says so by having only one part.
    pub fn new(
        id: impl Into<ElementId>,
        shape: ShapeName,
        percent: Option<f32>,
        label: impl Into<SharedString>,
    ) -> Self {
        Self {
            id: id.into(),
            shape,
            percent,
            label: label.into(),
        }
    }
}

impl RenderOnce for ShapeGauge {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let is_still = !is_smooth(cx);
        let target = self
            .percent
            .map_or(0., |percent| percent / 100.)
            .clamp(0., 1.);
        let (used, moving) = glide_sample(key(&self.id, "fill"), target, window, cx);
        let used = used.clamp(0., 1.);
        let state = EmblemState::of_load(self.percent);
        let scheme = *Theme::of(cx);
        let track = scheme.secondary_container;
        let active = match state {
            EmblemState::Critical => scheme.error,
            _ => scheme.primary,
        };
        let (color, on_color) = state.colors(&scheme);
        let (color, on_color) = if is_still {
            (color, on_color)
        } else {
            let effect = Spring::EFFECTS;
            (
                animate_color(key(&self.id, "color"), effect, color, window, cx),
                animate_color(key(&self.id, "on-color"), effect, on_color, window, cx),
            )
        };
        let shape = self.shape;
        div()
            .relative()
            .flex_none()
            .size(Self::SIZE)
            .flex()
            .items_center()
            .justify_center()
            .child(
                canvas(
                    |_, _, _| {},
                    move |bounds, (), window, cx| {
                        if !bounds.intersects(&window.content_mask().bounds) {
                            return;
                        }
                        if moving {
                            // Half a device pixel along the ring, which is about as long as a
                            // circle.
                            let length = f32::from(bounds.size.width) * PI * window.scale_factor();
                            let visible = (0.5 / length.max(1.)).max(SETTLED);
                            redraw_after(until_visible(used - target, visible), window, cx);
                        }
                        let outline = outline(shape, bounds.inset(Self::STROKE / 2.));
                        let [used, left] = parts(used, Self::GAP);
                        paint(&section(&outline, left), track, window);
                        paint(&section(&outline, used), active, window);
                    },
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            )
            .child(
                MorphingShape::new(
                    key(&self.id, "inside"),
                    shape,
                    Self::SIZE * Self::INNER,
                    color,
                )
                .still(is_still)
                .child(
                    div()
                        .type_emphasized(TITLE_LARGE)
                        .tabular_numbers()
                        .text_color(on_color)
                        .child(self.label),
                ),
            )
    }
}

/// What is used and what is left, each from where to where in turns. One without length is empty.
fn parts(used: f32, gap: f32) -> [(f32, f32); 2] {
    // The gaps open along with the used part, so an empty ring is whole.
    let gap = gap.min(used);
    let left = (used + gap, 1. - gap);
    [(0., used), if left.0 < left.1 { left } else { (0., 0.) }]
}

/// The points of the shape, clockwise from the top.
fn outline(shape: ShapeName, bounds: Bounds<Pixels>) -> Vec<Point<Pixels>> {
    let points = shape.unit_points().iter();
    points
        .map(|(x, y)| bounds.origin + point(bounds.size.width * *x, bounds.size.height * *y))
        .collect()
}

/// The part of a closed `outline` between two moments of its turn.
fn section(outline: &[Point<Pixels>], (from, to): (f32, f32)) -> Vec<Point<Pixels>> {
    let count = outline.len();
    if count == 0 || from >= to {
        return Vec::new();
    }
    let at = |turn: f32| {
        let position = turn * count as f32;
        let (index, rest) = (position as usize, position.fract());
        let (a, b) = (outline[index % count], outline[(index + 1) % count]);
        a + (b - a) * rest
    };
    let between = (0..=count)
        .map(|index| index as f32 / count as f32)
        .filter(|turn| from < *turn && *turn < to);
    [from]
        .into_iter()
        .chain(between)
        .chain([to])
        .map(at)
        .collect()
}

fn paint(line: &[Point<Pixels>], color: Hsla, window: &mut Window) {
    if line.is_empty() {
        return;
    }
    let mut path = PathBuilder::fill().with_style(PathStyle::Stroke(StrokeOptions {
        line_width: ShapeGauge::STROKE.into(),
        line_cap: LineCap::Round,
        // Shapes are sampled with 120 points (~3° per join), so bevel joins look identical to
        // round joins without generating hundreds of quadratic arc curves per ring.
        line_join: LineJoin::Bevel,
        ..Default::default()
    }));
    path.add_polygon(line, false);
    // Fails only without a length, when there is nothing to paint.
    if let Ok(path) = path.build() {
        window.paint_path(path, color);
    }
}

#[cfg(test)]
mod tests {
    use gpui::size;

    use super::*;

    #[test]
    fn a_gap_separates_both_parts_at_both_ends() {
        assert_eq!(parts(0., 0.05), [(0., 0.), (0., 1.)], "empty and whole");
        let [used, left] = parts(0.5, 0.05);
        assert_eq!(used, (0., 0.5));
        assert!((left.0 - 0.55).abs() < 1e-6 && (left.1 - 0.95).abs() < 1e-6);
        assert_eq!(parts(0.95, 0.05)[1], (0., 0.), "no room for what is left");
        assert_eq!(parts(1., 0.05), [(0., 1.), (0., 0.)]);
    }

    #[test]
    fn a_section_starts_and_ends_exactly_where_asked() {
        let square = [(0., 0.), (1., 0.), (1., 1.), (0., 1.)].map(|(x, y)| point(px(x), px(y)));
        let half = section(&square, (0., 0.5));
        assert_eq!(half, [square[0], square[1], square[2]]);
        let across = section(&square, (0.125, 0.375));
        let expected = [(0.5, 0.), (1., 0.), (1., 0.5)].map(|(x, y)| point(px(x), px(y)));
        assert_eq!(across, expected);
        let whole = section(&square, (0., 1.));
        assert_eq!(whole.first(), whole.last(), "it ends where it starts");
        assert_eq!(section(&square, (0.5, 0.5)), []);
    }

    #[test]
    fn every_shape_fits_and_starts_at_the_top() {
        let bounds = Bounds::new(point(px(10.), px(20.)), size(px(100.), px(100.)));
        for shape in ShapeName::ALL {
            let outline = outline(shape, bounds);
            assert!(outline.iter().all(|it| bounds.dilate(px(0.1)).contains(it)));
            assert!(outline[0].y < bounds.center().y, "{shape:?}");
        }
    }
}
