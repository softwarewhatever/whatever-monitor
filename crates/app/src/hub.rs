//! Delivers snapshots, from a [`Backend`] or from past moments, to the views that asked for them.

use std::{
    any::{Any, TypeId, type_name},
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
    sync::Arc,
};

use gpui::{App, Context, Entity, Global, Subscription, prelude::*};
use monitor_core::Recordable;

use crate::backend::{AnySnapshot, Backend, BackendEvent, ConnectionState, EventReceiver, Moment};

/// The latest snapshot of one type, observable by views.
pub struct Topic<T> {
    latest: Option<Arc<T>>,
}

/// Registry of topics, backed by a single [`Backend`] (local or remote). Clones share the same
/// topics.
///
/// Topics are fed either by live backend updates or, all together, with recorded snapshots of one
/// past moment. Views cannot tell the difference.
#[derive(Clone)]
pub struct Hub {
    backend: Arc<dyn Backend>,
    topics: Rc<RefCell<HashMap<TypeId, Rc<dyn AnyEntry>>>>,
    /// Of every topic the backend provides.
    demands: Rc<HashMap<TypeId, Rc<Demand>>>,
    /// Retains the latest live snapshot for topics that do not yet have a subscribed view, so
    /// backend slots are always drained and future wakes are never suppressed.
    pending_live: Rc<RefCell<HashMap<TypeId, AnySnapshot>>>,
    /// Retains the latest shown past moment so views subscribing while already in the past receive
    /// their recorded snapshot immediately.
    last_moment: Rc<RefCell<HashMap<TypeId, Option<AnySnapshot>>>>,
    live: Rc<Cell<bool>>,
    connection: Entity<ConnectionState>,
}

impl Global for Hub {}

/// A [`TypedEntry`] whose snapshot type is not known.
trait AnyEntry {
    fn as_any(&self) -> &dyn Any;
    /// Puts a snapshot of this entry's type in the topic.
    fn show(&self, snapshot: Option<AnySnapshot>, cx: &mut App);
}

struct TypedEntry<T> {
    topic: Entity<Topic<T>>,
    demand: Rc<Demand>,
}

impl<T: Recordable> AnyEntry for TypedEntry<T> {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn show(&self, snapshot: Option<AnySnapshot>, cx: &mut App) {
        let snapshot = snapshot.and_then(|snapshot| snapshot.downcast::<T>().ok());
        set_topic(&self.topic, snapshot, cx);
    }
}

fn set_topic<T: 'static>(topic: &Entity<Topic<T>>, latest: Option<Arc<T>>, cx: &mut App) {
    topic.update(cx, |topic, cx| {
        topic.latest = latest;
        cx.notify();
    });
}

/// Tells the [`Backend`] whether a topic is currently wanted: by any live view, or because the hub
/// keeps everything running.
struct Demand {
    backend: Arc<dyn Backend>,
    topic: TypeId,
    viewers: Cell<usize>,
    live: Cell<bool>,
    kept: Cell<bool>,
    wanted: Cell<bool>,
}

impl Demand {
    fn update(&self) {
        let wanted = self.kept.get() || (self.live.get() && self.viewers.get() > 0);
        if self.wanted.replace(wanted) != wanted {
            self.backend.set_topic_wanted(self.topic, wanted);
        }
    }
}

/// Counts as one viewer until dropped.
struct Viewer(Rc<Demand>);

impl Viewer {
    fn new(demand: Rc<Demand>) -> Self {
        demand.viewers.update(|viewers| viewers + 1);
        demand.update();
        Self(demand)
    }
}

impl Drop for Viewer {
    fn drop(&mut self) {
        self.0.viewers.update(|viewers| viewers - 1);
        self.0.update();
    }
}

impl Hub {
    pub fn new(backend: Arc<dyn Backend>, cx: &mut App) -> Self {
        let connection = cx.new(|_| backend.connection_state());
        let demand = |topic| {
            let demand = Demand {
                backend: backend.clone(),
                topic,
                viewers: Cell::new(0),
                live: Cell::new(true),
                kept: Cell::new(false),
                wanted: Cell::new(false),
            };
            (topic, Rc::new(demand))
        };
        Self {
            demands: Rc::new(backend.topics().into_iter().map(demand).collect()),
            backend,
            topics: Rc::default(),
            pending_live: Rc::default(),
            last_moment: Rc::default(),
            live: Rc::new(Cell::new(true)),
            connection,
        }
    }

    /// Spawns the task delivering backend events into this hub. Drop the returned task to stop it.
    pub fn spawn(&self, events: EventReceiver, cx: &mut App) -> gpui::Task<()> {
        let hub = self.clone();
        cx.spawn(async move |cx| {
            while let Some(event) = events.recv().await {
                cx.update(|cx| hub.handle_event(event, cx));
            }
        })
    }

    /// Whether both have the same topics.
    pub fn is_same(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.topics, &other.topics)
    }

    /// Keeps every topic up to date even while no view shows it, so that nothing has to be fetched
    /// again when one does, and no chart misses a sample.
    pub fn keep_running(&self, keep: bool) {
        for demand in self.demands.values() {
            demand.kept.set(keep);
            demand.update();
        }
    }

    pub fn is_read_only(&self) -> bool {
        self.backend.is_read_only()
    }

    pub fn can_configure_sources(&self) -> bool {
        self.backend.can_configure_sources()
    }

    pub fn backend(&self) -> Arc<dyn Backend> {
        self.backend.clone()
    }

    pub fn connection(&self) -> Entity<ConnectionState> {
        self.connection.clone()
    }

    pub fn connection_state(&self, cx: &App) -> ConnectionState {
        self.connection.read(cx).clone()
    }

    fn handle_event(&self, event: BackendEvent, cx: &mut App) {
        match event {
            BackendEvent::Updated(id) => self.apply(id, cx),
            BackendEvent::Connection(state) => self.set_connection(state, cx),
        }
    }

    pub(crate) fn set_connection(&self, state: ConnectionState, cx: &mut App) {
        self.connection.update(cx, |current, cx| {
            if *current != state {
                *current = state;
                cx.notify();
            }
        });
    }

    fn apply(&self, id: TypeId, cx: &mut App) {
        // While in the past, new snapshots replace each other in their backend slots.
        if !self.live.get() {
            return;
        }
        let Some(latest) = self.backend.take_latest(id) else {
            return;
        };
        let entry = self.topics.borrow().get(&id).cloned();
        match entry {
            Some(entry) => entry.show(Some(latest), cx),
            None => {
                self.pending_live.borrow_mut().insert(id, latest);
            }
        }
    }

    /// Connects the topics to live updates, or disconnects them so that [`Hub::show`] can be used.
    /// It is all or nothing, so that views never mix the present with the past.
    pub fn set_live(&self, live: bool, cx: &mut App) {
        if self.live.replace(live) == live {
            return;
        }
        if live {
            self.last_moment.borrow_mut().clear();
        }
        for demand in self.demands.values() {
            demand.live.set(live);
            demand.update();
        }
        if live {
            for id in self.backend.topics() {
                self.apply(id, cx);
            }
        }
    }

    /// Forgets what is not kept up to date, so that a view opened later does not start with something
    /// outdated.
    pub fn forget_unseen(&self, cx: &mut App) {
        let is_unseen = |id: &TypeId| {
            let demand = self.demands.get(id);
            demand.is_none_or(|demand| !demand.kept.get() && demand.viewers.get() == 0)
        };
        self.pending_live
            .borrow_mut()
            .retain(|id, _| !is_unseen(id));
        let unseen: Vec<_> = {
            let topics = self.topics.borrow();
            let unseen = topics.iter().filter(|(id, _)| is_unseen(id));
            unseen.map(|(_, entry)| entry.clone()).collect()
        };
        for entry in unseen {
            entry.show(None, cx);
        }
    }

    /// Shows a past moment in every topic, unless the hub has gone back to live meanwhile.
    pub fn show(&self, moment: Moment, cx: &mut App) {
        if self.live.get() {
            return;
        }
        {
            let mut last = self.last_moment.borrow_mut();
            for (id, snapshot) in &moment {
                last.insert(*id, snapshot.clone());
            }
        }
        for (id, snapshot) in moment {
            let entry = self.topics.borrow().get(&id).cloned();
            if let Some(entry) = entry {
                entry.show(snapshot, cx);
            }
        }
    }

    /// Shows that nothing is known, in every topic, unless the hub has gone back to live meanwhile.
    pub fn show_nothing(&self, cx: &mut App) {
        let topics = self.backend.topics().into_iter();
        self.show(topics.map(|id| (id, None)).collect(), cx);
    }

    /// Like [`Hub::subscribe`], but returns `None` if the backend does not provide `T`.
    pub fn try_subscribe<T: Recordable>(
        &self,
        cx: &mut Context<impl Sized + 'static>,
    ) -> Option<TopicSubscription<T>> {
        let id = TypeId::of::<T>();
        if !self.backend.has_topic(id) {
            return None;
        }
        let entry = self.entry_or_init::<T>(cx);
        Some(TopicSubscription {
            topic: entry.topic.clone(),
            _observer: cx.observe(&entry.topic, |_, _, cx| cx.notify()),
            _viewer: Viewer::new(entry.demand.clone()),
        })
    }

    /// Re-renders the calling view on every new `T`, and keeps its topic wanted, until the returned
    /// value is dropped.
    ///
    /// # Panics
    /// If the backend does not provide `T`.
    pub fn subscribe<T: Recordable>(
        &self,
        cx: &mut Context<impl Sized + 'static>,
    ) -> TopicSubscription<T> {
        self.try_subscribe(cx)
            .unwrap_or_else(|| panic!("no collector registered for {}", type_name::<T>()))
    }

    fn entry_or_init<T: Recordable>(&self, cx: &mut App) -> Rc<TypedEntry<T>> {
        let id = TypeId::of::<T>();
        if let Some(existing) = self.topics.borrow().get(&id).cloned() {
            return existing
                .as_any()
                .downcast_ref::<TypedEntry<T>>()
                .map(|entry| {
                    Rc::new(TypedEntry {
                        topic: entry.topic.clone(),
                        demand: entry.demand.clone(),
                    })
                })
                .expect("topic TypeId matches TypedEntry<T>");
        }
        let latest = if !self.live.get() {
            self.last_moment
                .borrow()
                .get(&id)
                .cloned()
                .flatten()
                .and_then(|snapshot| snapshot.downcast::<T>().ok())
        } else {
            self.pending_live
                .borrow_mut()
                .remove(&id)
                .and_then(|snapshot| snapshot.downcast::<T>().ok())
        };
        let entry = Rc::new(TypedEntry {
            topic: cx.new(|_| Topic { latest }),
            demand: self.demands[&id].clone(),
        });
        self.topics.borrow_mut().insert(id, entry.clone());
        entry
    }
}

/// A view's access to one topic. Store it in the view: dropping it ends the subscription.
pub struct TopicSubscription<T: Recordable> {
    topic: Entity<Topic<T>>,
    _observer: Subscription,
    _viewer: Viewer,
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

    use monitor_core::{Collector, Failure, LoadFailure};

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
        pub fn deliver_next(&self, events: &EventReceiver, cx: &mut App) -> TypeId {
            loop {
                match events.recv_blocking().expect("the backend is running") {
                    BackendEvent::Updated(id) => {
                        self.apply(id, cx);
                        return id;
                    }
                    BackendEvent::Connection(state) => self.set_connection(state, cx),
                }
            }
        }

        /// Delivers a single [`BackendEvent`], including connection state transitions.
        pub fn deliver_event(&self, events: &EventReceiver, cx: &mut App) -> BackendEvent {
            let event = events.recv_blocking().expect("the backend is running");
            self.handle_event(event.clone(), cx);
            event
        }

        /// Shows a snapshot in its own topic. Only while the hub is not live.
        pub fn show_one<T: Recordable>(&self, snapshot: T, cx: &mut App) {
            self.show(vec![(TypeId::of::<T>(), Some(Arc::new(snapshot)))], cx);
        }

        pub fn subscriber_count<T: Recordable>(&self) -> usize {
            self.backend.subscriber_count(TypeId::of::<T>())
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{
        sync::Mutex,
        time::{Duration, Instant},
    };

    use gpui::{IntoElement, Render, StyleRefinement, TestAppContext, Window, div};
    use monitor_core::{Collector, Decoder, Encoder, Failure, LoadFailure, Timestamp};
    use monitor_history::{Limits, Recorder};

    use super::{testing::Fixed, *};
    use crate::{
        backend::{HistoryError, LocalBackend, Overview, Survey},
        config::AppConfig,
        time_machine::TimeMachine,
    };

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
        let mut builder = LocalBackend::builder(recorder);
        builder.register(Fixed(A(1)));
        builder.register(Fixed(B(2)));
        let (backend, events) = builder.build();
        let hub = cx.update(|cx| {
            let hub = Hub::new(backend, cx);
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
            let id = cx.update(|_, cx| hub.deliver_next(&events, cx));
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
        let mut builder = LocalBackend::builder(recorder);
        builder.register(Counting(0));
        let (backend, _events) = builder.build();
        let timeline = backend.timeline().clone();
        let id = TypeId::of::<A>();
        let hub = cx.update(|cx| {
            monitor_design::init(cx);
            AppConfig::init(AppConfig::default(), cx);
            let hub = Hub::new(backend.clone(), cx);
            cx.set_global(hub.clone());
            TimeMachine::init(cx);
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

    struct MockRemoteBackend {
        slot: Mutex<Option<AnySnapshot>>,
        wanted: Mutex<bool>,
        /// Without one, there is history.
        history_error: Mutex<Option<HistoryError>>,
    }

    impl Backend for MockRemoteBackend {
        fn connection_state(&self) -> ConnectionState {
            ConnectionState::Connecting
        }

        fn is_read_only(&self) -> bool {
            true
        }

        fn control(&self, _: monitor_core::Control) -> Result<(), monitor_core::ControlFailure> {
            unreachable!("it is read-only")
        }

        fn has_topic(&self, topic: TypeId) -> bool {
            topic == TypeId::of::<A>()
        }

        fn topics(&self) -> Vec<TypeId> {
            vec![TypeId::of::<A>()]
        }

        fn set_topic_wanted(&self, topic: TypeId, wanted: bool) {
            if topic == TypeId::of::<A>() {
                *self.wanted.lock().unwrap() = wanted;
            }
        }

        fn set_recording(&self, _: bool) {}

        fn take_latest(&self, topic: TypeId) -> Option<AnySnapshot> {
            (topic == TypeId::of::<A>())
                .then(|| self.slot.lock().unwrap().take())
                .flatten()
        }

        fn history_start(&self) -> Option<Timestamp> {
            Some(Timestamp(1000))
        }

        fn restore_moment(&self, _: Timestamp) -> Result<Moment, HistoryError> {
            let recorded: AnySnapshot = Arc::new(A(7));
            match self.history_error.lock().unwrap().clone() {
                Some(error) => Err(error),
                None => Ok(vec![(TypeId::of::<A>(), Some(recorded))]),
            }
        }

        fn survey(&self, _: Survey) -> Result<Overview, HistoryError> {
            Err(HistoryError::Unavailable("not part of the test".into()))
        }

        fn can_configure_sources(&self) -> bool {
            false
        }

        fn list_sources(&self) -> Result<monitor_core::SourcesList, crate::backend::SourcesError> {
            Ok(monitor_core::SourcesList::default())
        }

        fn upsert_source(
            &self,
            _: Option<String>,
            _: monitor_core::SourceSpec,
        ) -> Result<String, crate::backend::SourcesError> {
            Err(crate::backend::SourcesError::Rejected("read-only".into()))
        }

        fn delete_source(&self, _: String) -> Result<(), crate::backend::SourcesError> {
            Err(crate::backend::SourcesError::Rejected("read-only".into()))
        }

        fn test_source(
            &self,
            _: monitor_core::SourceSpec,
        ) -> Result<monitor_core::SourceProbeResult, crate::backend::SourcesError> {
            Err(crate::backend::SourcesError::Disconnected("offline".into()))
        }

        fn subscriber_count(&self, topic: TypeId) -> usize {
            usize::from(topic == TypeId::of::<A>() && *self.wanted.lock().unwrap())
        }
    }

    #[gpui::test]
    fn a_mock_backend_drives_connection_state_and_snapshots(cx: &mut TestAppContext) {
        let (tx, rx) = async_channel::unbounded();
        let events = EventReceiver::Channel(rx);
        let backend = Arc::new(MockRemoteBackend {
            slot: Mutex::new(None),
            wanted: Mutex::new(false),
            history_error: Mutex::new(Some(HistoryError::Disconnected("ssh closed".into()))),
        });
        let hub = cx.update(|cx| {
            monitor_design::init(cx);
            AppConfig::init(AppConfig::default(), cx);
            let hub = Hub::new(backend.clone(), cx);
            cx.set_global(hub.clone());
            TimeMachine::init(cx);
            hub
        });
        assert!(hub.is_read_only());
        assert_eq!(
            cx.update(|cx| hub.connection_state(cx)),
            ConnectionState::Connecting
        );

        let (probe, cx) = cx.add_window_view(|_, cx| Probe::<A>::new(cx));
        cx.run_until_parked();
        assert_eq!(hub.subscriber_count::<A>(), 1);
        assert!(cx.update(|_, cx| {
            let sub = cx.new(|cx| hub.try_subscribe::<B>(cx));
            sub.read(cx).is_none()
        }));

        tx.send_blocking(BackendEvent::Connection(ConnectionState::Connected))
            .unwrap();
        assert_eq!(
            cx.update(|_, cx| hub.deliver_event(&events, cx)),
            BackendEvent::Connection(ConnectionState::Connected)
        );
        assert_eq!(
            cx.update(|_, cx| hub.connection_state(cx)),
            ConnectionState::Connected
        );

        *backend.slot.lock().unwrap() = Some(Arc::new(A(42)));
        tx.send_blocking(BackendEvent::Updated(TypeId::of::<A>()))
            .unwrap();
        cx.update(|_, cx| hub.deliver_next(&events, cx));
        cx.run_until_parked();
        let latest = probe.read_with(cx, |probe, cx| probe.subscription.latest(cx));
        assert_eq!(latest.as_deref(), Some(&A(42)));

        let machine = cx.update(|_, cx| TimeMachine::global(cx));
        machine.update(cx, |machine, cx| machine.go_to(Timestamp(1000), cx));
        cx.run_until_parked();
        let error = machine.read_with(cx, |machine, _| machine.load_error().cloned());
        assert_eq!(error, Some(HistoryError::Disconnected("ssh closed".into())));

        tx.send_blocking(BackendEvent::Connection(ConnectionState::Disconnected(
            "eof".into(),
        )))
        .unwrap();
        cx.update(|_, cx| hub.deliver_event(&events, cx));
        assert_eq!(
            cx.update(|_, cx| hub.connection_state(cx)),
            ConnectionState::Disconnected("eof".into())
        );

        // Once the connection is back, the moment that could not be loaded is.
        *backend.history_error.lock().unwrap() = None;
        machine.update(cx, |machine, cx| machine.retry(cx));
        cx.run_until_parked();
        let error = machine.read_with(cx, |machine, _| machine.load_error().cloned());
        assert_eq!(error, None);
        let shown = probe.read_with(cx, |probe, cx| probe.subscription.latest(cx));
        assert_eq!(shown.as_deref(), Some(&A(7)));
    }

    #[gpui::test]
    fn a_topic_recorded_before_any_view_opens_still_updates_live(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let recorder = Recorder::open(dir.path().into(), Limits::default());
        let mut builder = LocalBackend::builder(recorder);
        builder.register(Counting(0));
        builder.register(Fixed(B(7)));
        let (backend, events) = builder.build();
        let hub = cx.update(|cx| {
            monitor_design::init(cx);
            AppConfig::init(AppConfig::default(), cx);
            let hub = Hub::new(backend.clone(), cx);
            cx.set_global(hub.clone());
            TimeMachine::init(cx);
            hub
        });

        // Drain initial wakes for both topics while no view has subscribed yet.
        let mut seen_a = false;
        let mut seen_b = false;
        while !(seen_a && seen_b) {
            let id = cx.update(|cx| hub.deliver_next(&events, cx));
            seen_a |= id == TypeId::of::<A>();
            seen_b |= id == TypeId::of::<B>();
        }

        // Opening A later immediately shows the buffered snapshot, and future wakes keep arriving.
        let (probe_a, cx) = cx.add_window_view(|_, cx| Probe::<A>::new(cx));
        let first_a = probe_a
            .read_with(cx, |probe, cx| probe.subscription.latest(cx))
            .expect("buffered live snapshot for A")
            .0;
        assert!(first_a >= 1);
        loop {
            let id = cx.update(|_, cx| hub.deliver_next(&events, cx));
            if id == TypeId::of::<A>() {
                break;
            }
        }
        let next_a = probe_a
            .read_with(cx, |probe, cx| probe.subscription.latest(cx))
            .expect("updated live snapshot for A")
            .0;
        assert!(next_a > first_a);

        // Returning from the past drains unsubscribed topics too.
        cx.update(|_, cx| hub.set_live(false, cx));
        cx.update(|_, cx| hub.set_live(true, cx));
        let (probe_b, cx) = cx.add_window_view(|_, cx| Probe::<B>::new(cx));
        let latest_b = probe_b.read_with(cx, |probe, cx| probe.subscription.latest(cx));
        assert_eq!(latest_b.as_deref(), Some(&B(7)));
    }
}
