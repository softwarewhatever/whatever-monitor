use std::{
    sync::{
        Arc, Condvar, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

#[derive(Default)]
struct State {
    /// Bumped on every `0 -> 1`, so a collector sleeping through a quick `1 -> 0 -> 1` still
    /// notices the new subscriber.
    activations: u64,
    shutdown: bool,
}

/// Counts a topic's subscribers and blocks its collector thread while there are none.
///
/// `subscribers` only changes while `state` is locked, so a wakeup cannot slip in between the
/// collector checking the count and going to sleep.
#[derive(Default)]
pub(crate) struct Gate {
    subscribers: AtomicUsize,
    state: Mutex<State>,
    changed: Condvar,
}

impl Gate {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn subscribers(&self) -> usize {
        self.subscribers.load(Ordering::Acquire)
    }

    pub(crate) fn subscribe(self: &Arc<Self>) -> SubscriptionGuard {
        let mut state = self.lock();
        if self.subscribers.fetch_add(1, Ordering::AcqRel) == 0 {
            state.activations += 1;
            self.changed.notify_all();
        }
        SubscriptionGuard { gate: self.clone() }
    }

    pub(crate) fn shut_down(&self) {
        self.lock().shutdown = true;
        self.changed.notify_all();
    }

    /// Blocks until there is a subscriber. Returns the current activation, or `None` on shutdown.
    pub(crate) fn wait_active(&self, on_pause: impl FnOnce()) -> Option<u64> {
        let mut state = self.lock();
        if self.subscribers() == 0 && !state.shutdown {
            on_pause();
            state = self
                .changed
                .wait_while(state, |s| !s.shutdown && self.subscribers() == 0)
                .unwrap_or_else(PoisonError::into_inner);
        }
        (!state.shutdown).then_some(state.activations)
    }

    /// Sleeps for `interval`, returning early on shutdown, when the last subscriber leaves, or
    /// when a new activation has started.
    pub(crate) fn sleep(&self, interval: Duration, activation: u64) {
        let state = self.lock();
        drop(self.changed.wait_timeout_while(state, interval, |s| {
            !s.shutdown && self.subscribers() > 0 && s.activations == activation
        }));
    }
}

/// Keeps a topic's collector running. Dropping the last guard pauses it.
#[must_use = "dropping the guard immediately ends the subscription"]
pub struct SubscriptionGuard {
    gate: Arc<Gate>,
}

impl Drop for SubscriptionGuard {
    fn drop(&mut self) {
        let _state = self.gate.lock();
        if self.gate.subscribers.fetch_sub(1, Ordering::AcqRel) == 1 {
            self.gate.changed.notify_all();
        }
    }
}
