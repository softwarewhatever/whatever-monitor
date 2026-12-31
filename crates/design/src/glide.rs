use std::time::{Duration, Instant};

use gpui::{App, ElementId, Global, Window};
use gpui_m3::MotionSettings;

/// Seconds to cover 63% of the distance; 92% takes 2.5 times as long and 99% about 5 times.
const TIME_CONSTANT: f32 = 0.2;

/// Remaining distance that is no longer visible, as a fraction of the full range.
pub(crate) const SETTLED: f32 = 0.001;

/// Whether measured values glide to each new sample (the default) or jump straight to it.
struct SmoothSlides(bool);

impl Global for SmoothSlides {}

pub fn set_smooth_slides(on: bool, cx: &mut App) {
    cx.set_global(SmoothSlides(on));
    // Cached views do not observe the setting, so redraw everything.
    cx.refresh_windows();
}

/// While on, everything jumps whatever the preference: values that belong to unrelated moments must
/// not glide into each other.
struct HeldStill(bool);

impl Global for HeldStill {}

pub fn hold_still(on: bool, cx: &mut App) {
    cx.set_global(HeldStill(on));
    cx.refresh_windows();
}

pub(crate) fn is_smooth(cx: &App) -> bool {
    cx.try_global::<SmoothSlides>()
        .is_none_or(|smooth| smooth.0)
        && !cx.try_global::<HeldStill>().is_some_and(|held| held.0)
        && !MotionSettings::get(cx).reduced
}

/// Exponential ease-out: moves fastest right after a new target, then ever more gently.
#[derive(Debug, Clone, Copy)]
struct Glide {
    start: f32,
    target: f32,
    started: Instant,
}

impl Glide {
    fn at_rest(target: f32, now: Instant) -> Self {
        Self {
            start: target,
            target,
            started: now,
        }
    }

    fn position(&self, now: Instant) -> f32 {
        let elapsed = now.duration_since(self.started).as_secs_f32();
        let remaining = (self.start - self.target) * (-elapsed / TIME_CONSTANT).exp();
        if remaining.abs() < SETTLED {
            self.target
        } else {
            self.target + remaining
        }
    }

    fn update(&mut self, target: f32, now: Instant) -> f32 {
        if target != self.target {
            *self = Self {
                start: self.position(now),
                target,
                started: now,
            };
        }
        self.position(now)
    }
}

/// How long until something that glides looks different: it has moved by `visible`, or has that little
/// left to go. Both are distances in the same unit.
pub(crate) fn until_visible(remaining: f32, visible: f32) -> Duration {
    let remaining = remaining.abs();
    if remaining <= visible || visible <= 0. {
        return Duration::ZERO;
    }
    let moved = -(1. - visible / remaining).ln();
    let arrived = (remaining / visible).ln();
    Duration::from_secs_f32(TIME_CONSTANT * moved.min(arrived))
}

/// The eased position of `target` and whether it is still moving. Does not schedule a frame on its
/// own so callers can check visibility and pixel-snap thresholds during paint first.
pub(crate) fn glide_sample(
    id: ElementId,
    target: f32,
    window: &mut Window,
    cx: &mut App,
) -> (f32, bool) {
    if !is_smooth(cx) {
        return (target, false);
    }
    let now = Instant::now();
    let state = window.use_keyed_state(id, cx, |_, _| Glide::at_rest(target, now));
    let position = state.update(cx, |glide, _| glide.update(target, now));
    (position, position != target)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn starts_fast_and_ends_gently() {
        let start = Instant::now();
        let at = |millis| start + Duration::from_millis(millis);
        let mut glide = Glide::at_rest(0.13, start);

        assert_eq!(glide.update(0.5, start), 0.13);
        let progress = |position: f32| (position - 0.13) / (0.5 - 0.13);
        assert!(progress(glide.update(0.5, at(200))) > 0.6);
        assert!(progress(glide.update(0.5, at(500))) > 0.9);
        assert!(glide.update(0.5, at(500)) < 0.5, "still easing");
        assert_eq!(glide.update(0.5, at(1500)), 0.5);
    }

    #[test]
    fn redraws_less_often_the_slower_it_moves() {
        let fast = until_visible(100., 0.5);
        let slow = until_visible(-2., 0.5);
        assert!(fast < Duration::from_millis(2), "{fast:?}");
        assert!(slow > Duration::from_millis(50), "{slow:?}");
        assert_eq!(until_visible(0.4, 0.5), Duration::ZERO);
        // It is then exactly as far as it says.
        let left = 2. * (-slow.as_secs_f32() / TIME_CONSTANT).exp();
        assert!((left - 1.5).abs() < 0.001, "{left}");
    }

    #[test]
    fn a_new_target_continues_from_the_current_position() {
        let start = Instant::now();
        let halfway = start + Duration::from_millis(150);
        let mut glide = Glide::at_rest(0., start);
        glide.update(1., start);
        let before = glide.position(halfway);
        assert_eq!(glide.update(0.2, halfway), before);
        // It heads back down without ever passing the new target.
        for millis in 0..2000 {
            let position = glide.update(0.2, halfway + Duration::from_millis(millis));
            assert!((0.2..=before).contains(&position));
        }
    }
}
