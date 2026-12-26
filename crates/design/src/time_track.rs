use std::{ops::Range, rc::Rc};

use gpui::{
    App, Bounds, ContentMask, CursorStyle, ElementId, Hitbox, HitboxBehavior, Hsla, IntoElement,
    MouseButton, MouseDownEvent, MouseExitEvent, MouseMoveEvent, MouseUpEvent, Pixels, RenderOnce,
    ScrollEvent, ShapedLine, SharedString, TextAlign, Window, canvas, div, fill, pattern_slash,
    point, prelude::*, px, size,
};
use gpui_m3::{Theme, theme::alpha};

type Handler = Rc<dyn Fn(f32, &mut Window, &mut App)>;
type Label = Rc<dyn Fn(f32) -> SharedString>;

/// A stretch of time to slide through: solid where something was recorded and hatched where nothing
/// was, over a ruler, with a playhead at the moment being shown.
///
/// All positions go from 0 at the left edge to 1 at the right one, and may lie beyond either.
#[derive(IntoElement)]
pub struct TimeTrack {
    id: ElementId,
    known: Range<f32>,
    recorded: Vec<Range<f32>>,
    levels: Vec<(Range<f32>, f32)>,
    ticks: Vec<(f32, SharedString)>,
    playhead: Option<Playhead>,
    hover_label: Option<Label>,
    on_scrub: Option<Handler>,
    on_slide: Option<Handler>,
}

struct Playhead {
    position: f32,
    label: SharedString,
    color: Hsla,
    on_color: Hsla,
}

impl TimeTrack {
    const TRACK_TOP: Pixels = px(4.);
    const TRACK_HEIGHT: Pixels = px(44.);
    const RULER_HEIGHT: Pixels = px(20.);
    pub const HEIGHT: Pixels = px(72.);
    /// The middle of the part above the ruler, from the top.
    pub const TRACK_CENTER: Pixels = px(26.);

    const FONT_SIZE: Pixels = px(11.);
    const RADIUS: Pixels = px(10.);
    /// Around the playhead, like the handle of a slider.
    const PLAYHEAD_GAP: Pixels = px(4.);
    /// The least that a short recording or gap takes, so that it can still be seen.
    const MIN_WIDTH: Pixels = px(3.);
    /// Between the bars.
    const BAR_GAP: Pixels = px(2.);
    /// How far one notch of a mouse wheel slides.
    const WHEEL_NOTCH: Pixels = px(40.);

    pub fn new(id: impl Into<ElementId>) -> Self {
        Self {
            id: id.into(),
            known: 0. ..0.,
            recorded: Vec::new(),
            levels: Vec::new(),
            ticks: Vec::new(),
            playhead: None,
            hover_label: None,
            on_scrub: None,
            on_slide: None,
        }
    }

    /// Where something was recorded, in order. Elsewhere in `known`, nothing was; outside of it,
    /// that has yet to be found out.
    pub fn recorded(
        mut self,
        known: Range<f32>,
        recorded: impl IntoIterator<Item = Range<f32>>,
    ) -> Self {
        self.known = known;
        self.recorded = recorded.into_iter().collect();
        self
    }

    /// Bars inside the recorded parts, from 0 to 1 high.
    pub fn levels(mut self, levels: impl IntoIterator<Item = (Range<f32>, f32)>) -> Self {
        self.levels = levels.into_iter().collect();
        self
    }

    /// The labels of the ruler.
    pub fn ticks(mut self, ticks: impl IntoIterator<Item = (f32, SharedString)>) -> Self {
        self.ticks = ticks.into_iter().collect();
        self
    }

    /// The moment being shown. `on_color` is for the label on top of `color`.
    pub fn playhead(
        mut self,
        position: f32,
        label: impl Into<SharedString>,
        color: Hsla,
        on_color: Hsla,
    ) -> Self {
        self.playhead = Some(Playhead {
            position,
            label: label.into(),
            color,
            on_color,
        });
        self
    }

    /// What to call the position under the pointer.
    pub fn hover_label(mut self, label: impl Fn(f32) -> SharedString + 'static) -> Self {
        self.hover_label = Some(Rc::new(label));
        self
    }

    /// Called with the position clicked or dragged to. Dragging can go beyond the edges.
    pub fn on_scrub(mut self, handler: impl Fn(f32, &mut Window, &mut App) + 'static) -> Self {
        self.on_scrub = Some(Rc::new(handler));
        self
    }

    /// Called when scrolling, with how far to move everything to the right, as a part of the width.
    pub fn on_slide(mut self, handler: impl Fn(f32, &mut Window, &mut App) + 'static) -> Self {
        self.on_slide = Some(Rc::new(handler));
        self
    }
}

#[derive(Default)]
struct Pointer {
    hover: Option<f32>,
    dragging: bool,
}

impl RenderOnce for TimeTrack {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let pointer = window.use_keyed_state(self.id.clone(), cx, |_, _| Pointer::default());
        let chart = canvas(
            |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
            move |bounds, hitbox, window, cx| {
                let (hover, dragging) = {
                    let pointer = pointer.read(cx);
                    (pointer.hover, pointer.dragging)
                };
                window.with_content_mask(Some(ContentMask { bounds }), |window| {
                    self.paint(bounds, hover, dragging, window, cx);
                });
                if self.on_scrub.is_some() {
                    window.set_cursor_style(CursorStyle::PointingHand, &hitbox);
                }
                self.listen(bounds, hitbox, pointer, window);
            },
        )
        .size_full();
        div().w_full().h(Self::HEIGHT).child(chart)
    }
}

impl TimeTrack {
    fn listen(
        self,
        bounds: Bounds<Pixels>,
        hitbox: Hitbox,
        pointer: gpui::Entity<Pointer>,
        window: &mut Window,
    ) {
        let position = move |x: Pixels| (x - bounds.left()) / bounds.size.width.max(px(1.));

        if let Some(scrub) = self.on_scrub.clone() {
            let (pointer, hitbox) = (pointer.clone(), hitbox.clone());
            window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                let hit = phase.bubble() && hitbox.is_hovered(window);
                if hit && event.button == MouseButton::Left {
                    pointer.update(cx, |pointer, cx| {
                        pointer.dragging = true;
                        cx.notify();
                    });
                    scrub(position(event.position.x), window, cx);
                }
            });
        }
        if let Some(slide) = self.on_slide {
            let hitbox = hitbox.clone();
            window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
                if phase.bubble() && hitbox.should_handle_scroll(window) {
                    let delta = event.delta.pixel_delta(Self::WHEEL_NOTCH);
                    // Mice only scroll vertically.
                    let delta = if delta.x.abs() > delta.y.abs() {
                        delta.x
                    } else {
                        delta.y
                    };
                    slide(delta / bounds.size.width.max(px(1.)), window, cx);
                    cx.stop_propagation();
                }
            });
        }
        let scrub = self.on_scrub;
        let moved = pointer.clone();
        window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
            if !phase.bubble() {
                return;
            }
            let at = position(event.position.x);
            let hover = hitbox.is_hovered(window).then_some(at);
            let dragging = moved.read(cx).dragging && event.pressed_button.is_some();
            let was = moved.read(cx);
            if was.hover != hover || was.dragging != dragging {
                moved.update(cx, |pointer, cx| {
                    *pointer = Pointer { hover, dragging };
                    cx.notify();
                });
            }
            if let Some(scrub) = scrub.as_ref().filter(|_| dragging) {
                scrub(at, window, cx);
            }
        });
        let left = pointer.clone();
        window.on_mouse_event(move |_: &MouseExitEvent, _, _, cx| {
            if left.read(cx).hover.is_some() {
                left.update(cx, |pointer, cx| {
                    pointer.hover = None;
                    cx.notify();
                });
            }
        });
        window.on_mouse_event(move |_: &MouseUpEvent, _, _, cx| {
            if pointer.read(cx).dragging {
                pointer.update(cx, |pointer, cx| {
                    pointer.dragging = false;
                    cx.notify();
                });
            }
        });
    }

    fn paint(
        &self,
        bounds: Bounds<Pixels>,
        hover: Option<f32>,
        dragging: bool,
        window: &mut Window,
        cx: &mut App,
    ) {
        let scheme = *Theme::of(cx);
        let track = Bounds::new(
            point(bounds.left(), bounds.top() + Self::TRACK_TOP),
            size(bounds.size.width, Self::TRACK_HEIGHT),
        );
        let x = |position: f32| track.left() + track.size.width * position;

        // What is not known looks empty, and not like a gap.
        let base = alpha(scheme.surface_container_highest, 0.4);
        window.paint_quad(fill(track, base).corner_radii(Self::RADIUS));
        for gap in gaps(&self.known, &self.recorded) {
            let Some(area) = part(track, &gap) else {
                continue;
            };
            let hatching = pattern_slash(alpha(scheme.outline, 0.65), 1.5, 6.);
            window.paint_quad(fill(area, hatching).corner_radii(radius(area)));
            let label = shape("No data".into(), scheme.on_surface_variant, window);
            let pill = pill_size(&label);
            if area.size.width >= pill.width + px(16.) {
                let origin = area.center() - point(pill.width / 2., pill.height / 2.);
                paint_pill(&label, origin, scheme.surface_container_low, window, cx);
            }
        }

        let playhead = self.playhead.as_ref();
        // Like in a media player, what lies ahead is fainter.
        let ahead = playhead.map_or(track.right(), |playhead| x(playhead.position));
        for recorded in &self.recorded {
            let Some(area) = part(track, recorded) else {
                continue;
            };
            window.paint_quad(fill(area, scheme.secondary_container).corner_radii(radius(area)));
            for (period, level) in &self.levels {
                let left = (x(period.start) + Self::BAR_GAP / 2.).max(area.left() + px(1.));
                let right = (x(period.end) - Self::BAR_GAP / 2.).min(area.right() - px(1.));
                if right - left < px(1.) {
                    continue;
                }
                let width = right - left;
                let room = area.size.height - px(12.);
                // Even an idle moment has a dot.
                let height = (room * level.clamp(0., 1.)).max(width.min(px(4.)));
                let origin = point(left, area.center().y - height / 2.);
                let color = if left < ahead {
                    scheme.primary
                } else {
                    alpha(scheme.primary, 0.4)
                };
                let bar = Bounds::new(origin, size(width, height));
                window.paint_quad(fill(bar, color).corner_radii(width.min(height) / 2.));
            }
        }

        let ruler = track.bottom() + px(4.);
        // Where the labels in front of the ruler are.
        let mut covered: Vec<Range<Pixels>> = Vec::new();
        let mut cover = |label: &ShapedLine, at: Pixels| {
            let left = pill_left(label, at, bounds);
            covered.push(left - px(6.)..left + pill_size(label).width + px(6.));
            point(left, ruler)
        };

        if let Some(playhead) = playhead {
            let at = x(playhead.position);
            // Out of sight, only the label stays, to tell which way it is.
            let label = match playhead.position {
                position if position < 0. => format!("‹ {}", playhead.label).into(),
                position if position > 1. => format!("{} ›", playhead.label).into(),
                _ => {
                    let width = if dragging { px(2.) } else { px(4.) };
                    // Not `clamp`, which panics if there is no room at all.
                    let at = at
                        .min(bounds.right() - width / 2.)
                        .max(bounds.left() + width / 2.);
                    let line = |width: Pixels, top: Pixels, bottom: Pixels| {
                        let left = at - width / 2.;
                        Bounds::from_corners(point(left, top), point(left + width, bottom))
                    };
                    let around = width + Self::PLAYHEAD_GAP * 2.;
                    let gap = line(around, track.top(), track.bottom());
                    window.paint_quad(fill(gap, scheme.surface_container_low));
                    let handle = line(width, bounds.top(), ruler);
                    window.paint_quad(fill(handle, playhead.color).corner_radii(width / 2.));
                    playhead.label.clone()
                }
            };
            let label = shape(label, playhead.on_color, window);
            let origin = cover(&label, at);
            paint_pill(&label, origin, playhead.color, window, cx);
        }

        if let Some((position, label)) = hover.filter(|_| !dragging).zip(self.hover_label.as_ref())
        {
            let line = point(x(position), track.top());
            let line = Bounds::new(line, size(px(1.), track.size.height));
            window.paint_quad(fill(line, scheme.on_surface));
            let label = shape(label(position), scheme.inverse_on_surface, window);
            let origin = cover(&label, x(position));
            paint_pill(&label, origin, scheme.inverse_surface, window, cx);
        }

        for (position, label) in &self.ticks {
            let at = x(*position);
            let label = shape(label.clone(), scheme.on_surface_variant, window);
            let (left, right) = (at - label.width() / 2., at + label.width() / 2.);
            // A label cut short would be misleading.
            let fits = left >= bounds.left() && right <= bounds.right();
            if fits
                && !covered
                    .iter()
                    .any(|pill| left < pill.end && right > pill.start)
            {
                let line = Bounds::new(point(at, track.bottom()), size(px(1.), px(4.)));
                window.paint_quad(fill(line, scheme.outline));
                paint_text(&label, point(left, ruler), window, cx);
            }
        }
    }
}

/// The parts of `known` where nothing was recorded.
fn gaps(known: &Range<f32>, recorded: &[Range<f32>]) -> Vec<Range<f32>> {
    let mut gaps = Vec::new();
    let mut from = known.start;
    for recorded in recorded {
        if recorded.start > from {
            gaps.push(from..recorded.start.min(known.end));
        }
        from = from.max(recorded.end);
    }
    if from < known.end {
        gaps.push(from..known.end);
    }
    gaps
}

/// Where `range` is in the track, unless it is out of sight.
fn part(track: Bounds<Pixels>, range: &Range<f32>) -> Option<Bounds<Pixels>> {
    if range.end <= 0. || range.start >= 1. {
        return None;
    }
    let left = track.left() + track.size.width * range.start.max(0.);
    let right = track.left() + track.size.width * range.end.min(1.);
    // Leaves a little room to the neighbor, if there is any to spare.
    let width = (right - left - px(1.)).max(TimeTrack::MIN_WIDTH);
    Some(Bounds::new(
        point(left.min(track.right() - width), track.top()),
        size(width, track.size.height),
    ))
}

fn radius(area: Bounds<Pixels>) -> Pixels {
    TimeTrack::RADIUS.min(area.size.width / 2.)
}

fn shape(text: SharedString, color: Hsla, window: &Window) -> ShapedLine {
    let mut run = window.text_style().to_run(text.len());
    run.color = color;
    window
        .text_system()
        .shape_line(text, TimeTrack::FONT_SIZE, &[run], None)
}

fn pill_size(label: &ShapedLine) -> gpui::Size<Pixels> {
    size(label.width() + px(16.), TimeTrack::RULER_HEIGHT)
}

/// Centered on `at`, but not beyond the edges.
fn pill_left(label: &ShapedLine, at: Pixels, bounds: Bounds<Pixels>) -> Pixels {
    let width = pill_size(label).width;
    (at - width / 2.)
        .min(bounds.right() - width)
        .max(bounds.left())
}

fn paint_pill(
    label: &ShapedLine,
    origin: gpui::Point<Pixels>,
    color: Hsla,
    window: &mut Window,
    cx: &mut App,
) {
    let pill = Bounds::new(origin, pill_size(label));
    window.paint_quad(fill(pill, color).corner_radii(pill.size.height / 2.));
    paint_text(label, origin + point(px(8.), px(0.)), window, cx);
}

fn paint_text(label: &ShapedLine, origin: gpui::Point<Pixels>, window: &mut Window, cx: &mut App) {
    // Fails only if a glyph cannot be rasterized; the track is still worth showing.
    let height = TimeTrack::RULER_HEIGHT;
    let _ = label.paint(origin, height, TextAlign::Left, None, window, cx);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whatever_was_not_recorded_is_a_gap() {
        assert_eq!(gaps(&(0. ..1.), &[]), [0. ..1.]);
        assert_eq!(gaps(&(0. ..1.), &[0.25..0.5]), [0. ..0.25, 0.5..1.]);
        assert_eq!(
            gaps(&(-0.5..1.), &[-0.5..0., 0.5..0.75, 0.875..1.5]),
            [0. ..0.5, 0.75..0.875]
        );
        assert_eq!(gaps(&(0. ..1.), &[-1. ..2.]), []);
        // Nothing is claimed about what is not known yet.
        assert_eq!(gaps(&(0. ..0.), &[]), []);
    }

    #[test]
    fn a_short_part_can_still_be_seen() {
        let track = Bounds::new(point(px(10.), px(0.)), size(px(100.), px(40.)));
        assert_eq!(part(track, &(-1. ..0.)), None);
        assert_eq!(part(track, &(1. ..2.)), None);
        for range in [0.5..0.5001, 0.9999..1.] {
            let part = part(track, &range).unwrap();
            assert_eq!(part.size.width, TimeTrack::MIN_WIDTH);
            assert!(part.right() <= track.right());
        }
        assert_eq!(part(track, &(-1. ..2.)).unwrap().size.width, px(99.));
    }
}
