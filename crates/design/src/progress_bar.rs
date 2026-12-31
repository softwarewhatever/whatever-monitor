use gpui::{
    App, Bounds, ElementId, Hsla, IntoElement, Pixels, RenderOnce, Window, canvas, fill, point,
    prelude::*, px, size,
};
use gpui_m3::{Theme, motion::key};

use crate::{
    glide::{SETTLED, glide_sample, until_visible},
    pace::redraw_after,
};

/// From this fraction up, the bar takes the error color.
pub(crate) const DANGER_FROM: f32 = 0.9;

/// The Material 3 Expressive linear indicator: a pill for the part in use, another for what is left,
/// a gap between them, and a dot that marks the end. It glides to each new fraction.
///
/// `gpui-m3` comes close, but its `LinearProgress` has no gap or dot, its `WavyProgress` has a fixed
/// thin stroke, and the springs of both keep moving in the past.
#[derive(IntoElement)]
pub struct ProgressBar {
    id: ElementId,
    fraction: f32,
}

impl ProgressBar {
    pub const HEIGHT: Pixels = px(8.);
    const GAP: Pixels = px(4.);

    /// `fraction` goes from 0 to 1.
    pub fn new(id: impl Into<ElementId>, fraction: f32) -> Self {
        Self {
            id: id.into(),
            fraction,
        }
    }
}

impl RenderOnce for ProgressBar {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let target = self.fraction.clamp(0., 1.);
        let (position, moving) = glide_sample(key(&self.id, "fill"), target, window, cx);
        let position = position.clamp(0., 1.);
        let scheme = Theme::of(cx);
        let track = scheme.secondary_container;
        let active = if target >= DANGER_FROM {
            scheme.error
        } else {
            scheme.primary
        };
        canvas(
            |_, _, _| {},
            move |bounds, (), window, cx| {
                if !bounds.intersects(&window.content_mask().bounds) {
                    return;
                }
                let device_width = f32::from(bounds.size.width) * window.scale_factor();
                // Stop once the remaining travel is smaller than half a device pixel, since
                // `pixel_snap` would draw the exact same bar until the glide settles.
                let tolerance = if device_width > 0. {
                    (0.5 / device_width).max(SETTLED)
                } else {
                    SETTLED
                };
                let remaining = (position - target).abs();
                let fraction = if moving && remaining >= tolerance {
                    redraw_after(until_visible(remaining, tolerance), window, cx);
                    position
                } else {
                    target
                };
                // GPUI snaps every edge to whole pixels. Snapping this one first keeps the gap from
                // changing width while the bar glides.
                let end = window.pixel_snap(bounds.left() + bounds.size.width * fraction);
                let parts = Parts::new(bounds, end);
                paint_pill(parts.active, active, window);
                paint_pill(parts.track, track, window);
                paint_pill(parts.stop, active, window);
            },
        )
        .w_full()
        .h(Self::HEIGHT)
    }
}

#[derive(Debug, PartialEq)]
struct Parts {
    active: Bounds<Pixels>,
    track: Bounds<Pixels>,
    stop: Bounds<Pixels>,
}

impl Parts {
    /// `end` is where the active part ends.
    fn new(bounds: Bounds<Pixels>, end: Pixels) -> Self {
        // The gap opens along with the active part, so an empty bar is all track.
        let gap = ProgressBar::GAP.min(end - bounds.left());
        let track = pill(bounds, end + gap, bounds.right());
        // As far from the end as from the sides. It shrinks with a track too short to be a pill.
        let inset = track.size.height / 4.;
        let diameter = track.size.height / 2.;
        Self {
            active: pill(bounds, bounds.left(), end),
            track,
            stop: Bounds::new(
                point(
                    track.right() - inset - diameter,
                    track.center().y - diameter / 2.,
                ),
                size(diameter, diameter),
            ),
        }
    }
}

/// The part of `bounds` between `left` and `right`. When that is too short for round ends, it is a
/// smaller circle instead of a sliver.
fn pill(bounds: Bounds<Pixels>, left: Pixels, right: Pixels) -> Bounds<Pixels> {
    let width = (right - left).max(px(0.));
    let height = bounds.size.height.min(width);
    let top = bounds.center().y - height / 2.;
    // From the right edge, so that a track without room left stays inside the bar.
    let left = left.min(right);
    Bounds::new(point(left, top), size(width, height))
}

fn paint_pill(bounds: Bounds<Pixels>, color: Hsla, window: &mut Window) {
    if !bounds.is_empty() {
        window.paint_quad(fill(bounds, color).corner_radii(bounds.size.height / 2.));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parts(end: f32) -> Parts {
        let bounds = Bounds::new(point(px(10.), px(20.)), size(px(200.), px(8.)));
        Parts::new(bounds, px(10. + end))
    }

    fn rect(x: f32, y: f32, width: f32, height: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(x), px(y)), size(px(width), px(height)))
    }

    #[test]
    fn a_gap_separates_what_is_used_from_what_is_left() {
        let parts = parts(50.);
        assert_eq!(parts.active, rect(10., 20., 50., 8.));
        assert_eq!(parts.track, rect(64., 20., 146., 8.));
        assert_eq!(parts.stop, rect(204., 22., 4., 4.));
    }

    #[test]
    fn an_empty_bar_is_all_track() {
        let parts = parts(0.);
        assert!(parts.active.is_empty());
        assert_eq!(parts.track, rect(10., 20., 200., 8.));
    }

    #[test]
    fn a_full_bar_has_no_track_or_stop() {
        for end in [196., 198., 200.] {
            let parts = parts(end);
            assert_eq!(parts.active.size.width, px(end));
            assert!(parts.track.is_empty());
            assert!(parts.stop.is_empty());
        }
    }

    #[test]
    fn short_parts_shrink_to_circles() {
        assert_eq!(parts(2.).active, rect(10., 23., 2., 2.));
        let nearly_full = parts(192.);
        assert_eq!(nearly_full.track, rect(206., 22., 4., 4.));
        assert_eq!(nearly_full.stop, rect(207., 23., 2., 2.));
    }
}
