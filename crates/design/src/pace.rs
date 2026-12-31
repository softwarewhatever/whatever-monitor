//! Redraws what moves only as often as it can be seen to.
//!
//! Each frame costs the whole window, and the desktop then composes the screen again. A chart slides
//! by some ten pixels per second, so at the refresh rate of the monitor most frames would be the same
//! as the one before. Instead, whatever moves says when it will next look different.

use std::{
    collections::{BTreeMap, HashMap},
    time::{Duration, Instant},
};

use gpui::{App, EntityId, Global, Window};

/// Time between two moments at which anything redraws. They are the same for everything, so that
/// several charts which move at different times share their frames.
const BEAT: Duration = Duration::from_nanos(16_666_667);

/// The views that wait for each beat. A view is there only once, at the first beat it needs: it then
/// asks again for whatever is still moving in it.
struct Pace {
    start: Instant,
    beats: BTreeMap<u64, Vec<EntityId>>,
    next: HashMap<EntityId, u64>,
}

impl Global for Pace {}

impl Pace {
    fn new(start: Instant) -> Self {
        Self {
            start,
            beats: BTreeMap::new(),
            next: HashMap::new(),
        }
    }

    /// The first beat after `moment`.
    fn beat_after(&self, moment: Instant) -> u64 {
        let elapsed = moment.saturating_duration_since(self.start).as_nanos();
        (elapsed / BEAT.as_nanos()) as u64 + 1
    }

    fn time_of(&self, beat: u64) -> Instant {
        self.start + Duration::from_nanos(beat * BEAT.as_nanos() as u64)
    }

    /// Returns the beat if nothing waited for it yet, so that it needs a timer.
    fn add(&mut self, view: EntityId, moment: Instant) -> Option<u64> {
        let beat = self.beat_after(moment);
        if let Some(&planned) = self.next.get(&view) {
            if planned <= beat {
                return None;
            }
            // Its timer finds nobody, which does no harm.
            if let Some(views) = self.beats.get_mut(&planned) {
                views.retain(|other| *other != view);
            }
        }
        self.next.insert(view, beat);
        let is_new = !self.beats.contains_key(&beat);
        self.beats.entry(beat).or_default().push(view);
        is_new.then_some(beat)
    }

    fn take(&mut self, beat: u64) -> Vec<EntityId> {
        let views = self.beats.remove(&beat).unwrap_or_default();
        for view in &views {
            self.next.remove(view);
        }
        views
    }
}

/// Redraws the current view at the first beat after `delay`. Only while painting.
pub(crate) fn redraw_after(delay: Duration, window: &Window, cx: &mut App) {
    let view = window.current_view();
    let now = cx.background_executor().now();
    if !cx.has_global::<Pace>() {
        cx.set_global(Pace::new(now));
    }
    let pace = cx.global_mut::<Pace>();
    let Some(beat) = pace.add(view, now + delay) else {
        return;
    };
    let wait = pace.time_of(beat).saturating_duration_since(now);
    let timer = cx.background_executor().timer(wait);
    cx.spawn(async move |cx| {
        timer.await;
        cx.update(|cx| {
            for view in cx.global_mut::<Pace>().take(beat) {
                cx.notify(view);
            }
        });
    })
    .detach();
}

/// How many views are waiting to be redrawn.
#[cfg(test)]
pub(crate) fn waiting(cx: &App) -> usize {
    cx.try_global::<Pace>().map_or(0, |pace| pace.next.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view(id: u64) -> EntityId {
        EntityId::from(id)
    }

    #[test]
    fn views_that_move_at_about_the_same_time_share_a_beat() {
        let start = Instant::now();
        let mut pace = Pace::new(start);
        let at = |millis| start + Duration::from_millis(millis);
        assert_eq!(pace.add(view(1), at(20)), Some(2));
        assert_eq!(pace.add(view(2), at(30)), None, "it has a timer");
        assert_eq!(pace.add(view(3), at(40)), Some(3));
        assert_eq!(pace.take(2), [view(1), view(2)]);
        assert_eq!(pace.take(3), [view(3)]);
        assert!(pace.next.is_empty() && pace.beats.is_empty());
    }

    #[test]
    fn a_view_waits_only_for_the_first_beat_it_needs() {
        let start = Instant::now();
        let mut pace = Pace::new(start);
        let at = |millis| start + Duration::from_millis(millis);
        assert_eq!(pace.add(view(1), at(40)), Some(3));
        assert_eq!(pace.add(view(1), at(100)), None);
        assert_eq!(pace.add(view(1), at(5)), Some(1));
        assert_eq!(pace.take(1), [view(1)]);
        assert!(pace.take(3).is_empty());
    }

    #[test]
    fn a_beat_is_always_yet_to_come() {
        let start = Instant::now();
        let mut pace = Pace::new(start);
        let beat = pace.add(view(1), start + BEAT).unwrap();
        assert!(pace.time_of(beat) > start + BEAT);
    }
}
