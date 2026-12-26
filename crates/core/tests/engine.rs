use std::{
    any::TypeId,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering::SeqCst},
    },
    thread::sleep,
    time::{Duration, Instant},
};

use monitor_core::{
    Collector, Decoder, Encoder, Engine, Failure, FailureCause, LoadFailure, LoadFailureCollector,
    Recordable,
};

const TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, PartialEq)]
struct Tick(usize);

impl Recordable for Tick {
    const NAME: &'static str = "tick";
    const VERSION: u16 = 1;

    fn encode(&self, out: &mut Encoder) {
        out.integer(self.0 as u64);
    }

    fn decode(_: u16, input: &mut Decoder) -> Option<Self> {
        Some(Self(input.integer()? as usize))
    }
}

struct Counter {
    calls: Arc<AtomicUsize>,
    interval: Duration,
}

impl LoadFailure for Counter {
    /// Fails to load something on the first collection only.
    fn load_failures(&self) -> Vec<Failure> {
        let failure = Failure {
            what: "First".into(),
            source: "nowhere".into(),
            cause: FailureCause::Missing,
        };
        (self.calls.load(SeqCst) == 1)
            .then_some(failure)
            .into_iter()
            .collect()
    }
}

impl Collector for Counter {
    type Output = Tick;

    fn interval(&self) -> Duration {
        self.interval
    }

    fn collect(&mut self) -> Tick {
        Tick(self.calls.fetch_add(1, SeqCst) + 1)
    }
}

fn counter(interval: Duration) -> (Counter, Arc<AtomicUsize>) {
    let calls = Arc::new(AtomicUsize::new(0));
    let collector = Counter {
        calls: calls.clone(),
        interval,
    };
    (collector, calls)
}

fn wait_until(what: &str, condition: impl Fn() -> bool) {
    let start = Instant::now();
    while !condition() {
        assert!(start.elapsed() < TIMEOUT, "timed out: {what}");
        sleep(Duration::from_millis(1));
    }
}

#[test]
fn slow_consumers_only_see_the_latest_value() {
    let (mut engine, wakes) = Engine::new();
    let (collector, calls) = counter(Duration::from_millis(1));
    let topic = engine.register(collector);

    let guard = topic.subscribe();
    wait_until("20 ticks", || calls.load(SeqCst) >= 20);
    drop(guard);
    drop(engine); // joins the thread, so the count is final

    let last = calls.load(SeqCst);
    assert_eq!(wakes.try_recv(), Some(TypeId::of::<Tick>()));
    assert_eq!(wakes.try_recv(), None, "only one wake may be queued");
    assert_eq!(topic.take_latest().as_deref(), Some(&Tick(last)));
    assert_eq!(topic.take_latest(), None);
}

#[test]
fn a_tap_sees_every_value() {
    let (mut engine, _wakes) = Engine::new();
    let (collector, calls) = counter(Duration::from_millis(1));
    let topic = engine.register(collector);
    let seen = Arc::new(AtomicUsize::new(0));
    topic.tap({
        let seen = seen.clone();
        // Each value must be the one after the last.
        move |tick| assert_eq!(seen.fetch_add(1, SeqCst) + 1, tick.0)
    });
    let guard = topic.subscribe();
    wait_until("20 ticks", || calls.load(SeqCst) >= 20);
    drop(guard);
    drop(engine);
    assert_eq!(seen.load(SeqCst), calls.load(SeqCst));
}

#[test]
fn a_new_wake_follows_each_take() {
    let (mut engine, wakes) = Engine::new();
    let topic = engine.register(counter(Duration::from_millis(1)).0);
    let _guard = topic.subscribe();

    let mut previous = 0;
    for _ in 0..10 {
        assert_eq!(wakes.recv_blocking(), Some(TypeId::of::<Tick>()));
        let tick = topic.take_latest().expect("a wake means a full slot").0;
        assert!(tick > previous);
        previous = tick;
    }
}

#[test]
fn failures_are_known_until_they_are_gone() {
    let (mut engine, wakes) = Engine::new();
    let register = engine.load_failures();
    let failures = engine.register(LoadFailureCollector::new(register.clone()));
    let ticks = engine.register(counter(Duration::from_secs(3600)).0);
    assert_eq!(register.snapshot().collectors, [], "it has not run");

    // By the time a snapshot arrives, so has what is missing in it.
    let guard = ticks.subscribe();
    assert_eq!(wakes.recv_blocking(), Some(TypeId::of::<Tick>()));
    let collectors = register.snapshot().collectors;
    assert_eq!(collectors[0].collector, "tick");
    assert_eq!(collectors[0].failures[0].what, "First");

    let _failures_guard = failures.subscribe();
    wait_until("the topic", || {
        let latest = failures.take_latest();
        latest.is_some_and(|latest| latest.collectors == collectors)
    });

    drop(guard);
    let _guard = ticks.subscribe();
    wait_until("a collection without failures", || {
        register.snapshot().collectors[0].failures.is_empty()
    });
}

#[test]
fn does_not_collect_without_subscribers() {
    let (mut engine, _wakes) = Engine::new();
    let (collector, calls) = counter(Duration::from_millis(1));
    let topic = engine.register(collector);
    sleep(Duration::from_millis(50));
    assert_eq!(calls.load(SeqCst), 0);

    let first = topic.subscribe();
    let second = topic.subscribe();
    drop(first);
    let seen = calls.load(SeqCst);
    wait_until("one guard keeps it running", || {
        calls.load(SeqCst) > seen + 5
    });

    drop(second);
    assert_eq!(topic.subscriber_count(), 0);
    sleep(Duration::from_millis(50)); // lets a collection already under way finish
    let paused_at = calls.load(SeqCst);
    sleep(Duration::from_millis(100));
    assert_eq!(calls.load(SeqCst), paused_at);
}

#[test]
fn resubscribing_collects_immediately() {
    let (mut engine, _wakes) = Engine::new();
    let (collector, calls) = counter(Duration::from_secs(3600));
    let topic = engine.register(collector);

    let guard = topic.subscribe();
    wait_until("first collection", || calls.load(SeqCst) == 1);
    drop(guard);
    sleep(Duration::from_millis(50)); // the thread parks

    let guard = topic.subscribe();
    wait_until("collection after a pause", || calls.load(SeqCst) == 2);

    // Too quick for the thread to see zero subscribers, yet it still counts as 0 -> 1.
    sleep(Duration::from_millis(50));
    drop(guard);
    let _guard = topic.subscribe();
    wait_until("collection after a quick flip", || calls.load(SeqCst) == 3);
}

#[test]
fn dropping_the_engine_ends_the_wake_stream() {
    let (mut engine, wakes) = Engine::new();
    let topic = engine.register(counter(Duration::from_secs(3600)).0);
    let _guard = topic.subscribe();
    assert!(wakes.recv_blocking().is_some());
    drop(engine);
    assert_eq!(wakes.recv_blocking(), None);
}

#[test]
#[should_panic(expected = "already registered")]
fn rejects_two_collectors_for_one_snapshot_type() {
    let (mut engine, _wakes) = Engine::new();
    engine.register(counter(Duration::from_secs(1)).0);
    engine.register(counter(Duration::from_secs(1)).0);
}
