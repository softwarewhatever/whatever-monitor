use std::{
    any::{TypeId, type_name},
    collections::HashSet,
    sync::Arc,
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use async_channel::{Receiver, Sender};

use crate::{Collector, LoadFailureRegister, Recordable, gate::Gate, topic::TopicHandle};

/// Runs each registered collector on its own thread. Dropping it stops and joins them all.
///
/// Collectors share one clock: those with the same interval collect at the same moments, however
/// long each takes. Their samples can then be compared, and charts of several move together.
pub struct Engine {
    /// When the shared clock started.
    epoch: Instant,
    wake: Sender<TypeId>,
    topics: HashSet<TypeId>,
    workers: Vec<Worker>,
    load_failures: LoadFailureRegister,
}

struct Worker {
    gate: Arc<Gate>,
    thread: JoinHandle<()>,
}

/// Announces which topics have a new snapshot in their slot.
pub struct WakeReceiver(Receiver<TypeId>);

impl WakeReceiver {
    /// The `TypeId` of the next updated snapshot type, or `None` once the engine is gone.
    pub async fn recv(&self) -> Option<TypeId> {
        self.0.recv().await.ok()
    }

    pub fn recv_blocking(&self) -> Option<TypeId> {
        self.0.recv_blocking().ok()
    }

    pub fn try_recv(&self) -> Option<TypeId> {
        self.0.try_recv().ok()
    }
}

impl Engine {
    pub fn new() -> (Self, WakeReceiver) {
        // Never holds more than one entry per topic; see `TopicHandle::publish`.
        let (wake, receiver) = async_channel::unbounded();
        let engine = Self {
            epoch: Instant::now(),
            wake,
            topics: HashSet::new(),
            workers: Vec::new(),
            load_failures: LoadFailureRegister::default(),
        };
        (engine, WakeReceiver(receiver))
    }

    /// What the registered collectors were unable to load, always up to date.
    pub fn load_failures(&self) -> LoadFailureRegister {
        self.load_failures.clone()
    }

    /// Adds a collector, paused until its topic gets a subscriber.
    ///
    /// # Panics
    /// If another collector already produces the same snapshot type.
    pub fn register<C: Collector>(&mut self, collector: C) -> TopicHandle<C::Output> {
        let name = short_type_name::<C::Output>();
        assert!(
            self.topics.insert(TypeId::of::<C::Output>()),
            "a collector for {name} is already registered"
        );

        let gate = Arc::new(Gate::default());
        let topic = TopicHandle::new(gate.clone(), self.wake.clone());
        let thread = thread::Builder::new()
            .name(name.to_owned())
            .spawn({
                let (gate, topic) = (gate.clone(), topic.clone());
                let load_failures = self.load_failures.clone();
                let epoch = self.epoch;
                move || run(collector, epoch, &gate, &topic, &load_failures, name)
            })
            .expect("failed to spawn a collector thread");
        self.workers.push(Worker { gate, thread });
        topic
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.wake.close();
        for worker in &self.workers {
            worker.gate.shut_down();
        }
        for worker in self.workers.drain(..) {
            // A collector that panicked has already reported it.
            let _ = worker.thread.join();
        }
    }
}

fn run<C: Collector>(
    mut collector: C,
    epoch: Instant,
    gate: &Gate,
    topic: &TopicHandle<C::Output>,
    load_failures: &LoadFailureRegister,
    name: &'static str,
) {
    let mut last_activation = 0;
    while let Some(activation) = gate.wait_active(|| log::debug!("{name}: collector paused")) {
        if activation != last_activation {
            log::debug!("{name}: collector resumed");
            last_activation = activation;
        }
        let started = epoch.elapsed();
        let snapshot = collector.collect();
        load_failures.report(C::Output::NAME, collector.load_failures());
        topic.publish(Arc::new(snapshot));
        let now = epoch.elapsed();
        let next = next_tick(started, now, collector.interval());
        gate.sleep(next - now, activation);
    }
    log::debug!("{name}: collector stopped");
}

/// When to collect again, at or after `now`: at a multiple of `interval`, about one `interval` after
/// the last collection `started`. All times are since the epoch.
///
/// The first collection after a pause can happen at any moment, so the next one follows it by half
/// an interval at least, and one and a half at most.
fn next_tick(started: Duration, now: Duration, interval: Duration) -> Duration {
    let earliest = now.max(started + interval / 2);
    let nanos = interval.as_nanos().max(1);
    let since_tick = earliest.as_nanos() % nanos;
    if since_tick == 0 {
        return earliest;
    }
    // Less than `interval`, so it fits.
    earliest + Duration::from_nanos_u128(nanos - since_tick)
}

fn short_type_name<T>() -> &'static str {
    let name = type_name::<T>();
    name.rsplit("::").next().unwrap_or(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECOND: Duration = Duration::from_secs(1);

    fn next(started: u64, took: u64, interval: Duration) -> u128 {
        let started = Duration::from_millis(started);
        next_tick(started, started + Duration::from_millis(took), interval).as_millis()
    }

    #[test]
    fn slow_and_fast_collectors_stay_together() {
        let (mut fast, mut slow) = (0, 0);
        for tick in 1..=1000 {
            fast = next(fast as u64, 1, SECOND);
            slow = next(slow as u64, 30, SECOND);
            assert_eq!((fast, slow), (tick * 1000, tick * 1000));
        }
    }

    #[test]
    fn joins_the_others_after_starting_at_any_moment() {
        assert_eq!(next(5_300, 5, SECOND), 6_000);
        assert_eq!(next(5_700, 5, SECOND), 7_000, "6 s would be too soon");
        // A wake-up a little late, or early, does not skip a tick.
        assert_eq!(next(6_002, 5, SECOND), 7_000);
        assert_eq!(next(5_999, 5, SECOND), 7_000);
    }

    #[test]
    fn a_collection_longer_than_the_interval_waits_for_the_next_tick() {
        assert_eq!(next(2_000, 1_200, SECOND), 4_000);
    }

    #[test]
    fn no_interval_means_at_once() {
        assert_eq!(next(2_000, 7, Duration::ZERO), 2_007);
    }
}
