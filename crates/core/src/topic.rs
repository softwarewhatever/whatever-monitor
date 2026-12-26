use std::{
    any::TypeId,
    sync::{Arc, Mutex, PoisonError},
};

use async_channel::Sender;

use crate::gate::{Gate, SubscriptionGuard};

/// The consumer side of one topic: its latest snapshot and its subscriptions.
pub struct TopicHandle<T> {
    inner: Arc<Inner<T>>,
}

type Tap<T> = Box<dyn Fn(&T) + Send>;

struct Inner<T> {
    slot: Mutex<Option<Arc<T>>>,
    taps: Mutex<Vec<Tap<T>>>,
    gate: Arc<Gate>,
    wake: Sender<TypeId>,
}

impl<T> Clone for TopicHandle<T> {
    fn clone(&self) -> Self {
        Self {
            inner: self.inner.clone(),
        }
    }
}

impl<T: Send + Sync + 'static> TopicHandle<T> {
    pub(crate) fn new(gate: Arc<Gate>, wake: Sender<TypeId>) -> Self {
        Self {
            inner: Arc::new(Inner {
                slot: Mutex::new(None),
                taps: Mutex::default(),
                gate,
                wake,
            }),
        }
    }

    /// Starts collection if this is the first subscriber; it stops when the last guard drops.
    pub fn subscribe(&self) -> SubscriptionGuard {
        self.inner.gate.subscribe()
    }

    pub fn subscriber_count(&self) -> usize {
        self.inner.gate.subscribers()
    }

    /// Calls `tap` with every snapshot, on the collector's thread. Unlike the slot, a tap misses
    /// none, but it does not keep the collector running.
    pub fn tap(&self, tap: impl Fn(&T) + Send + 'static) {
        let mut taps = self
            .inner
            .taps
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        taps.push(Box::new(tap));
    }

    /// Takes the latest snapshot out of the slot, or `None` if there is nothing new.
    pub fn take_latest(&self) -> Option<Arc<T>> {
        self.slot().take()
    }

    /// Overwrites the slot. A wake is sent only when the slot was empty: otherwise one is already
    /// on its way, so slow consumers never build up a backlog.
    pub(crate) fn publish(&self, value: Arc<T>) {
        let taps = self
            .inner
            .taps
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        for tap in taps.iter() {
            tap(&value);
        }
        drop(taps);

        let was_empty = self.slot().replace(value).is_none();
        if was_empty {
            // Fails only once the engine or the receiver is gone, when nobody is listening.
            let _ = self.inner.wake.try_send(TypeId::of::<T>());
        }
    }

    fn slot(&self) -> std::sync::MutexGuard<'_, Option<Arc<T>>> {
        self.inner
            .slot
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}
