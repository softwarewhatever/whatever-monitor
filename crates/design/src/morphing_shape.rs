use gpui::{
    AnyElement, App, Bounds, ElementId, FillOptions, FillRule, Hsla, IntoElement, Path,
    PathBuilder, PathStyle, Pixels, Point, RenderOnce, Window, canvas, div, point, prelude::*, px,
};
use gpui_m3::{
    ShapeName, Spring,
    motion::{animate_f32, animate_from, key},
};

#[derive(Clone, Copy, PartialEq, Eq)]
struct CachedShapeKey {
    shape: ShapeName,
    origin_x: u32,
    origin_y: u32,
    width: u32,
    height: u32,
    rotation: u32,
    scale: u32,
}

impl CachedShapeKey {
    fn new(shape: ShapeName, bounds: Bounds<Pixels>, rotation: f32, scale: f32) -> Self {
        Self {
            shape,
            origin_x: f32::from(bounds.origin.x).to_bits(),
            origin_y: f32::from(bounds.origin.y).to_bits(),
            width: f32::from(bounds.size.width).to_bits(),
            height: f32::from(bounds.size.height).to_bits(),
            rotation: rotation.to_bits(),
            scale: scale.to_bits(),
        }
    }
}

struct CachedPath {
    key: CachedShapeKey,
    path: Path,
}

/// Returns the single shape when no morph is in flight, so its built [`Path`] can be cached.
fn settled_shape(weights: &[(ShapeName, f32)]) -> Option<ShapeName> {
    let mut active = weights.iter().filter(|(_, weight)| *weight != 0.);
    let &(shape, _) = active.next()?;
    active.next().is_none().then_some(shape)
}

fn build_shape_path(
    weights: &[(ShapeName, f32)],
    bounds: Bounds<Pixels>,
    rotation: f32,
    scale: f32,
) -> Option<Path> {
    let mut path = PathBuilder::fill().with_style(PathStyle::Fill(FillOptions {
        fill_rule: FillRule::NonZero,
    }));
    path.add_polygon(&outline(weights, bounds, rotation, scale), true);
    // Fails only without an area, when there is nothing to paint.
    path.build().ok()
}

/// A shape of the M3 library that springs into another one whenever it is given another one.
///
/// `gpui-m3`'s `Shape` morphs between two fixed shapes. This one can be sent to any of them, also
/// while it is still on its way to the previous one, without a jump.
#[derive(IntoElement)]
pub struct MorphingShape {
    id: ElementId,
    shape: ShapeName,
    size: Pixels,
    color: Hsla,
    rotation: f32,
    scale: f32,
    is_still: bool,
    child: Option<AnyElement>,
}

impl MorphingShape {
    pub fn new(id: impl Into<ElementId>, shape: ShapeName, size: Pixels, color: Hsla) -> Self {
        Self {
            id: id.into(),
            shape,
            size,
            color,
            rotation: 0.,
            scale: 1.,
            is_still: false,
            child: None,
        }
    }

    /// Rotates the shape, but not its child, by `radians`.
    pub fn rotate(mut self, radians: f32) -> Self {
        self.rotation = radians;
        self
    }

    /// Draws the shape larger or smaller in the same space. The child keeps its size.
    pub fn scale(mut self, scale: f32) -> Self {
        self.scale = scale;
        self
    }

    /// Jumps to the shape instead of moving.
    pub fn still(mut self, is_still: bool) -> Self {
        self.is_still = is_still;
        self
    }

    /// What is in the middle of it.
    pub fn child(mut self, child: impl IntoElement) -> Self {
        self.child = Some(child.into_any_element());
        self
    }
}

impl RenderOnce for MorphingShape {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let shown = window.use_keyed_state(key(&self.id, "shown"), cx, |_, _| vec![self.shape]);
        let cached =
            window.use_keyed_state(key(&self.id, "path"), cx, |_, _| Option::<CachedPath>::None);
        // Without a notification: it is drawn right now.
        let shapes = shown.update(cx, |shown, _| {
            if self.is_still {
                *shown = vec![self.shape];
            } else if !shown.contains(&self.shape) {
                shown.push(self.shape);
            }
            shown.clone()
        });
        // Each shape has a weight of its own, so a change on the way only changes the targets.
        let weights: Vec<_> = shapes
            .into_iter()
            .enumerate()
            .map(|(index, shape)| {
                let id = key(&self.id, shape.label());
                let target = if shape == self.shape { 1. } else { 0. };
                let weight = if self.is_still {
                    target
                } else if index == 0 {
                    animate_f32(id, Spring::SPATIAL, target, window, cx)
                } else {
                    animate_from(id, Spring::SPATIAL, [0.], [target], window, cx)[0]
                };
                (shape, weight)
            })
            .collect();
        let (color, rotation, scale) = (self.color, self.rotation, self.scale);

        div()
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(self.size)
            .child(
                canvas(
                    |_, _, _| {},
                    move |bounds, _, window, cx| {
                        if !bounds.intersects(&window.content_mask().bounds) {
                            return;
                        }
                        let path = match settled_shape(&weights) {
                            Some(shape) => {
                                let key = CachedShapeKey::new(shape, bounds, rotation, scale);
                                if let Some(hit) = cached
                                    .read(cx)
                                    .as_ref()
                                    .filter(|entry| entry.key == key)
                                    .map(|entry| entry.path.clone())
                                {
                                    Some(hit)
                                } else {
                                    let built = build_shape_path(&weights, bounds, rotation, scale);
                                    if let Some(path) = &built {
                                        let path = path.clone();
                                        cached.update(cx, |slot, _| {
                                            *slot = Some(CachedPath { key, path });
                                        });
                                    }
                                    built
                                }
                            }
                            None => build_shape_path(&weights, bounds, rotation, scale),
                        };
                        if let Some(path) = path {
                            window.paint_path(path, color);
                        }
                    },
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            )
            .children(self.child)
    }
}

/// The weighted mean of the shapes. All of them have the same number of points.
fn outline(
    weights: &[(ShapeName, f32)],
    bounds: Bounds<Pixels>,
    rotation: f32,
    scale: f32,
) -> Vec<Point<Pixels>> {
    let total: f32 = weights.iter().map(|(_, weight)| weight).sum();
    let Some((first, _)) = weights.first() else {
        return Vec::new();
    };
    let shapes: Vec<_> = weights
        .iter()
        .filter(|(_, weight)| *weight != 0.)
        .map(|(shape, weight)| (shape.unit_points(), weight / total))
        .collect();
    let center = bounds.center();
    let width = f32::from(bounds.size.width) * scale;
    let height = f32::from(bounds.size.height) * scale;
    let (sin, cos) = rotation.sin_cos();
    (0..first.unit_points().len())
        .map(|index| {
            let (x, y) = shapes.iter().fold((0., 0.), |(x, y), (points, weight)| {
                let (px, py) = points[index];
                (x + px * weight, y + py * weight)
            });
            let (x, y) = ((x - 0.5) * width, (y - 0.5) * height);
            center + point(px(x * cos - y * sin), px(x * sin + y * cos))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use gpui::size;

    use super::*;

    fn unit() -> Bounds<Pixels> {
        Bounds::new(point(px(0.), px(0.)), size(px(1.), px(1.)))
    }

    #[test]
    fn a_single_shape_is_drawn_as_it_is() {
        let drawn = outline(
            &[(ShapeName::Gem, 1.), (ShapeName::Boom, 0.)],
            unit(),
            0.,
            1.,
        );
        let points = ShapeName::Gem.unit_points();
        assert_eq!(drawn.len(), points.len());
        for (drawn, (x, y)) in drawn.iter().zip(points) {
            assert!((f32::from(drawn.x) - x).abs() < 1e-4 && (f32::from(drawn.y) - y).abs() < 1e-4);
        }
    }

    #[test]
    fn every_shape_can_become_any_other() {
        let count = ShapeName::Circle.unit_points().len();
        for shape in ShapeName::ALL {
            assert_eq!(shape.unit_points().len(), count, "{shape:?}");
        }
        let halfway = [(ShapeName::Circle, 0.5), (ShapeName::Burst, 0.5)];
        assert_eq!(outline(&halfway, unit(), 1., 1.1).len(), count);
    }
}
