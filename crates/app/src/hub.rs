//! Delivers snapshots, from the collectors or from the recordings, to the views that asked for them.

use std::{
    any::{Any, TypeId, type_name},
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
    sync::Arc,
};

use gpui::{App, Context, Entity, Global, Subscription, prelude::*};
use monitor_core::{
    Collector, Engine, Recordable, SubscriptionGuard, Timestamp, TopicHandle, WakeReceiver,
};
use monitor_history::{Recorder, Timeline};

/// The latest snapshot of one type, observable by views.
pub struct Topic<T> {
    latest: Option<Arc<T>>,
}

/// Registry of topics, keyed by snapshot type. Clones share the same topics.
///
/// Topics are fed either by the collectors or, all together, with recorded snapshots of one past
/// moment. Views cannot tell the difference.
#[derive(Clone)]
pub struct Hub {
    topics: Rc<HashMap<TypeId, Box<dyn AnyEntry>>>,
    live: Rc<Cell<bool>>,
}

impl Global for Hub {}

impl Default for Hub {
    fn default() -> Self {
        Self {
            topics: Rc::default(),
            live: Rc::new(Cell::new(true)),
        }
    }
}

/// What every topic showed at one moment, by snapshot type.
pub type Moment = Vec<(TypeId, Option<AnySnapshot>)>;
type AnySnapshot = Box<dyn Any + Send>;

/// Reads a [`Moment`] from the recordings. Can be sent to another thread to do so.
pub struct MomentLoader(Vec<(TypeId, Load)>);

type Load = fn(&Timeline, Timestamp) -> Option<AnySnapshot>;

impl MomentLoader {
    pub fn load(self, timeline: &Timeline, time: Timestamp) -> Moment {
        let load = |(id, load): (TypeId, Load)| (id, load(timeline, time));
        self.0.into_iter().map(load).collect()
    }
}

/// A [`TypedEntry`] whose snapshot type is not known.
trait AnyEntry {
    fn as_any(&self) -> &dyn Any;
    /// Moves the snapshot waiting in the slot, if any, into the topic.
    fn apply(&self, cx: &mut App);
    /// Puts a snapshot of this entry's type in the topic.
    fn show(&self, snapshot: Option<AnySnapshot>, cx: &mut App);
    fn loader(&self) -> Load;
    fn set_live(&self, live: bool);
    fn set_recording(&self, recording: bool);
}

struct TypedEntry<T> {
    topic: Entity<Topic<T>>,
    demand: Rc<Demand<T>>,
}

impl<T: Recordable> AnyEntry for TypedEntry<T> {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn apply(&self, cx: &mut App) {
        if let Some(latest) = self.demand.handle.take_latest() {
            set_topic(&self.topic, Some(latest), cx);
        }
    }

    fn show(&self, snapshot: Option<AnySnapshot>, cx: &mut App) {
        let snapshot = snapshot.and_then(|snapshot| snapshot.downcast::<T>().ok());
        set_topic(&self.topic, snapshot.map(Arc::from), cx);
    }

    fn loader(&self) -> Load {
        |timeline, time| Some(Box::new(timeline.restore::<T>(time)?))
    }

    fn set_live(&self, live: bool) {
        self.demand.live.set(live);
        self.demand.update();
    }

    fn set_recording(&self, recording: bool) {
        self.demand.recording.set(recording);
        self.demand.update();
    }
}

fn set_topic<T: 'static>(topic: &Entity<Topic<T>>, latest: Option<Arc<T>>, cx: &mut App) {
    topic.update(cx, |topic, cx| {
        topic.latest = latest;
        cx.notify();
    });
}

/// Keeps a collector running exactly while its snapshots are of use: to be recorded, or to be
/// shown by a view that is not looking at the past.
struct Demand<T> {
    handle: TopicHandle<T>,
    viewers: Cell<usize>,
    live: Cell<bool>,
    recording: Cell<bool>,
    guard: RefCell<Option<SubscriptionGuard>>,
}

impl<T: Recordable> Demand<T> {
    fn update(&self) {
        let wanted = self.recording.get() || (self.live.get() && self.viewers.get() > 0);
        let mut guard = self.guard.borrow_mut();
        if !wanted {
            *guard = None;
        } else if guard.is_none() {
            *guard = Some(self.handle.subscribe());
        }
    }
}

/// Counts as one viewer until dropped.
struct Viewer<T: Recordable>(Rc<Demand<T>>);

impl<T: Recordable> Viewer<T> {
    fn new(demand: Rc<Demand<T>>) -> Self {
        demand.viewers.update(|viewers| viewers + 1);
        demand.update();
        Self(demand)
    }
}

impl<T: Recordable> Drop for Viewer<T> {
    fn drop(&mut self) {
        self.0.viewers.update(|viewers| viewers - 1);
        self.0.update();
    }
}

impl Hub {
    /// # Panics
    /// If the hub has already been started.
    pub fn register<C: Collector>(
        &mut self,
        engine: &mut Engine,
        recorder: &Recorder,
        collector: C,
        cx: &mut App,
    ) {
        let topics = Rc::get_mut(&mut self.topics).expect("register collectors before `start`");
        let handle = engine.register(collector);
        recorder.add_topic(&handle);
        let entry = TypedEntry {
            topic: cx.new(|_| Topic { latest: None }),
            demand: Rc::new(Demand {
                handle,
                viewers: Cell::new(0),
                live: Cell::new(true),
                recording: Cell::new(false),
                guard: RefCell::new(None),
            }),
        };
        topics.insert(TypeId::of::<C::Output>(), Box::new(entry));
    }

    /// Makes the hub available to views and starts the one task that feeds every topic. The task
    /// owns the engine, so collectors live as long as the app.
    pub fn start(self, engine: Engine, wakes: WakeReceiver, cx: &mut App) {
        cx.set_global(self.clone());
        cx.spawn(async move |cx| {
            let _engine = engine;
            while let Some(id) = wakes.recv().await {
                cx.update(|cx| self.apply(id, cx));
            }
        })
        .detach();
    }

    fn apply(&self, id: TypeId, cx: &mut App) {
        // While in the past, new snapshots replace each other in their slots.
        if !self.live.get() {
            return;
        }
        if let Some(entry) = self.topics.get(&id) {
            entry.apply(cx);
        }
    }

    /// Connects the topics to the collectors, or disconnects them so that [`Hub::show`] can be
    /// used. It is all or nothing, so that views never mix the present with the past.
    pub fn set_live(&self, live: bool, cx: &mut App) {
        if self.live.replace(live) == live {
            return;
        }
        for entry in self.topics.values() {
            entry.set_live(live);
            if live {
                entry.apply(cx);
            }
        }
    }

    /// Keeps every collector running while on.
    pub fn set_recording(&self, recording: bool) {
        for entry in self.topics.values() {
            entry.set_recording(recording);
        }
    }

    pub fn loader(&self) -> MomentLoader {
        let topics = self.topics.iter();
        MomentLoader(topics.map(|(id, entry)| (*id, entry.loader())).collect())
    }

    /// Shows a past moment in every topic, unless the hub has gone back to live meanwhile.
    pub fn show(&self, moment: Moment, cx: &mut App) {
        if self.live.get() {
            return;
        }
        for (id, snapshot) in moment {
            if let Some(entry) = self.topics.get(&id) {
                entry.show(snapshot, cx);
            }
        }
    }

    /// Re-renders the calling view on every new `T`, and keeps its collector running, until the
    /// returned value is dropped.
    ///
    /// # Panics
    /// If no collector produces `T`.
    pub fn subscribe<T: Recordable>(
        &self,
        cx: &mut Context<impl Sized + 'static>,
    ) -> TopicSubscription<T> {
        let entry = self.entry::<T>();
        TopicSubscription {
            topic: entry.topic.clone(),
            _observer: cx.observe(&entry.topic, |_, _, cx| cx.notify()),
            _viewer: Viewer::new(entry.demand.clone()),
        }
    }

    fn entry<T: Recordable>(&self) -> &TypedEntry<T> {
        self.topics
            .get(&TypeId::of::<T>())
            .and_then(|entry| entry.as_any().downcast_ref())
            .unwrap_or_else(|| panic!("no collector registered for {}", type_name::<T>()))
    }
}

/// A view's access to one topic. Store it in the view: dropping it ends the subscription.
pub struct TopicSubscription<T: Recordable> {
    topic: Entity<Topic<T>>,
    _observer: Subscription,
    _viewer: Viewer<T>,
}

impl<T: Recordable> TopicSubscription<T> {
    /// `None` if there is nothing yet or, in the past, nothing recorded at that moment.
    pub fn latest(&self, cx: &App) -> Option<Arc<T>> {
        self.topic.read(cx).latest.clone()
    }
}

#[cfg(test)]
pub mod testing {
    use std::time::Duration;

    use monitor_core::{Failure, LoadFailure};

    use super::*;

    /// Produces clones of a fixed snapshot, once per activation.
    pub struct Fixed<T>(pub T);

    impl<T> LoadFailure for Fixed<T> {
        fn load_failures(&self) -> Vec<Failure> {
            Vec::new()
        }
    }

    impl<T: Clone + Recordable> Collector for Fixed<T> {
        type Output = T;

        fn interval(&self) -> Duration {
            Duration::from_secs(3600)
        }

        fn collect(&mut self) -> T {
            self.0.clone()
        }
    }

    impl Hub {
        /// Stands in for the bridge task, so tests decide when snapshots arrive.
        pub fn deliver_next(&self, wakes: &WakeReceiver, cx: &mut App) -> TypeId {
            let id = wakes.recv_blocking().expect("the engine is running");
            self.apply(id, cx);
            id
        }

        /// Shows a snapshot in its own topic. Only while the hub is not live.
        pub fn show_one<T: Recordable>(&self, snapshot: T, cx: &mut App) {
            self.show(vec![(TypeId::of::<T>(), Some(Box::new(snapshot)))], cx);
        }

        pub fn subscriber_count<T: Recordable>(&self) -> usize {
            self.entry::<T>().demand.handle.subscriber_count()
        }
    }
}

#[cfg(test)]
mod tests {
    use gpui::{IntoElement, Render, StyleRefinement, TestAppContext, Window, div};
    use monitor_core::{Decoder, Encoder, Failure, LoadFailure};
    use monitor_history::Limits;

    use std::time::{Duration, Instant};

    use super::{testing::Fixed, *};
    use crate::{config::AppConfig, time_machine::TimeMachine};

    #[derive(Clone, Debug, PartialEq)]
    struct A(u32);
    #[derive(Clone, Debug, PartialEq)]
    struct B(u32);

    macro_rules! recordable {
        ($($type:ident),*) => {$(
            impl Recordable for $type {
                const NAME: &'static str = stringify!($type);
                const VERSION: u16 = 1;

                fn encode(&self, out: &mut Encoder) {
                    out.integer(self.0.into());
                }

                fn decode(_: u16, input: &mut Decoder) -> Option<Self> {
                    input.small_integer().map(Self)
                }
            }
        )*};
    }
    recordable!(A, B);

    struct Probe<T: Recordable> {
        subscription: TopicSubscription<T>,
        renders: usize,
    }

    impl<T: Recordable> Probe<T> {
        fn new(cx: &mut Context<Self>) -> Self {
            Self {
                subscription: cx.global::<Hub>().clone().subscribe(cx),
                renders: 0,
            }
        }
    }

    impl<T: Recordable> Render for Probe<T> {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            self.renders += 1;
            div()
        }
    }

    struct Parent {
        a: Entity<Probe<A>>,
        b: Entity<Probe<B>>,
    }

    impl Render for Parent {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let style = || StyleRefinement::default().w_full().h_10();
            div()
                .size_full()
                .child(self.a.clone().cached(style()))
                .child(self.b.clone().cached(style()))
        }
    }

    #[gpui::test]
    fn an_update_renders_only_the_views_on_that_topic(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let recorder = Recorder::open(dir.path().into(), Limits::default());
        let (mut engine, wakes) = Engine::new();
        let hub = cx.update(|cx| {
            let mut hub = Hub::default();
            hub.register(&mut engine, &recorder, Fixed(A(1)), cx);
            hub.register(&mut engine, &recorder, Fixed(B(2)), cx);
            cx.set_global(hub.clone());
            hub
        });
        let (parent, cx) = cx.add_window_view(|_, cx| Parent {
            a: cx.new(Probe::new),
            b: cx.new(Probe::new),
        });
        let (a, b) = parent.read_with(cx, |parent, _| (parent.a.clone(), parent.b.clone()));

        for _ in 0..2 {
            cx.run_until_parked();
            let before = (
                a.read_with(cx, |a, _| a.renders),
                b.read_with(cx, |b, _| b.renders),
            );
            let id = cx.update(|_, cx| hub.deliver_next(&wakes, cx));
            cx.run_until_parked();
            let after = (
                a.read_with(cx, |a, _| a.renders),
                b.read_with(cx, |b, _| b.renders),
            );
            let expected = if id == TypeId::of::<A>() {
                (before.0 + 1, before.1)
            } else {
                (before.0, before.1 + 1)
            };
            assert_eq!(after, expected);
        }

        let latest = a.read_with(cx, |a, cx| a.subscription.latest(cx));
        assert_eq!(latest.as_deref(), Some(&A(1)));
        let latest = b.read_with(cx, |b, cx| b.subscription.latest(cx));
        assert_eq!(latest.as_deref(), Some(&B(2)));
    }

    /// Produces 1, 2, 3 and so on.
    struct Counting(u32);

    impl LoadFailure for Counting {
        fn load_failures(&self) -> Vec<Failure> {
            Vec::new()
        }
    }

    impl Collector for Counting {
        type Output = A;

        fn interval(&self) -> Duration {
            Duration::from_millis(5)
        }

        fn collect(&mut self) -> A {
            self.0 += 1;
            A(self.0)
        }
    }

    fn wait_until(what: &str, condition: impl Fn() -> bool) {
        let start = Instant::now();
        while !condition() {
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "waited for {what}"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[gpui::test]
    fn travels_to_a_recorded_moment_and_back(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let recorder = Recorder::open(dir.path().into(), Limits::default());
        let timeline = recorder.timeline().clone();
        let (mut engine, _wakes) = Engine::new();
        let id = TypeId::of::<A>();
        let hub = cx.update(|cx| {
            monitor_design::init(cx);
            AppConfig::init(AppConfig::default(), cx);
            let mut hub = Hub::default();
            hub.register(&mut engine, &recorder, Counting(0), cx);
            cx.set_global(hub.clone());
            TimeMachine::init(recorder, cx);
            hub
        });
        // Recording needs no viewer.
        wait_until("a recording", || timeline.start().is_some());
        let start = timeline.start().unwrap();
        let recorded = timeline.restore::<A>(start).unwrap();

        let (probe, cx) = cx.add_window_view(|_, cx| Probe::<A>::new(cx));
        let latest = |cx: &mut gpui::VisualTestContext| {
            cx.run_until_parked();
            probe.read_with(cx, |probe, cx| probe.subscription.latest(cx))
        };
        let machine = cx.update(|_, cx| TimeMachine::global(cx));

        machine.update(cx, |machine, cx| machine.go_to(start, cx));
        assert_eq!(latest(cx).as_deref(), Some(&recorded));
        std::thread::sleep(Duration::from_millis(30));
        cx.update(|_, cx| hub.apply(id, cx));
        assert_eq!(
            latest(cx).as_deref(),
            Some(&recorded),
            "live data leaked in"
        );

        let earlier = start.before(Duration::from_secs(60));
        machine.update(cx, |machine, cx| machine.go_to(earlier, cx));
        assert_eq!(latest(cx), None, "nothing was recorded by then");
        assert!(!machine.read_with(cx, |machine, _| machine.has_data()));

        machine.update(cx, |machine, cx| machine.go_live(cx));
        assert!(latest(cx).unwrap().0 > recorded.0);

        // Without recording, the past needs no collectors.
        cx.update(|_, cx| AppConfig::update(cx, |config| config.history.record = false));
        cx.run_until_parked();
        assert_eq!(hub.subscriber_count::<A>(), 1);
        machine.update(cx, |machine, cx| machine.go_to(start, cx));
        cx.run_until_parked();
        assert_eq!(hub.subscriber_count::<A>(), 0);
        // Hiding the time bar must not strand the user in the past.
        cx.update(|_, cx| AppConfig::update(cx, |config| config.history.time_bar = false));
        cx.run_until_parked();
        assert_eq!(machine.read_with(cx, |machine, _| machine.moment()), None);
        assert_eq!(hub.subscriber_count::<A>(), 1);
    }
}
