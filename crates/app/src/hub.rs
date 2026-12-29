//! Delivers snapshots, from a [`Backend`] or from past moments, to the views that asked for them.

use std::{
    any::{Any, TypeId, type_name},
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
    sync::Arc,
    time::Duration,
};

use gpui::{App, Context, Entity, Global, Subscription, Task, prelude::*};
use monitor_core::{ChartSpan, LongCharts, Recordable, Timestamp};

use crate::backend::{
    AnySnapshot, Backend, BackendEvent, ConnectionState, EventReceiver, HistoryError, Moment,
};

/// The long charts of some topics.
pub type ChartsByTopic = HashMap<TypeId, LongCharts>;

/// When the charts of a snapshot are from.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ChartClock {
    /// When the snapshot was, and with it the latest sample.
    pub latest: Timestamp,
    /// How long each sample stands for. `None` if they are as they were measured.
    pub slot: Option<Duration>,
    pub is_live: bool,
}

impl ChartClock {
    /// From one sample to the next, if it is `natural` in the snapshot itself.
    pub fn seconds(&self, natural: usize) -> usize {
        self.slot.map_or(natural, |slot| slot.as_secs() as usize)
    }
}

/// The latest snapshot of one type, observable by views.
pub struct Topic<T> {
    /// As it came.
    plain: Option<Arc<T>>,
    /// What views get: the same, but with long charts if there are any.
    shown: Option<Arc<T>>,
    /// When it was.
    time: Timestamp,
    is_live: bool,
    /// What its long charts are made of. `None` without them, also while they load.
    charts: Option<LongCharts>,
    /// What came since they are loading.
    tail: Option<LongCharts>,
    loading: Option<Task<()>>,
}

impl<T: Recordable> Topic<T> {
    fn new(plain: Option<Arc<T>>, time: Timestamp, is_live: bool) -> Self {
        Self {
            shown: plain.clone(),
            plain,
            time,
            is_live,
            charts: None,
            tail: None,
            loading: None,
        }
    }

    fn refresh(&mut self) {
        let long = self.plain.as_ref().zip(self.charts.as_ref());
        let long = long.and_then(|(plain, charts)| plain.with_charts(charts));
        self.shown = long.map(Arc::new).or_else(|| self.plain.clone());
    }

    fn show_live(&mut self, plain: Option<Arc<T>>, time: Timestamp) {
        if !self.is_live {
            // They end at the past moment.
            self.charts = None;
        }
        if let Some(plain) = &plain {
            for charts in self.charts.iter_mut().chain(&mut self.tail) {
                charts.add(time, plain.chart_values());
            }
        }
        self.plain = plain;
        self.time = time;
        self.is_live = true;
        self.refresh();
    }

    fn show_past(&mut self, plain: Option<Arc<T>>, time: Timestamp, charts: Option<LongCharts>) {
        self.plain = plain;
        self.time = time;
        self.is_live = false;
        self.charts = charts;
        self.tail = None;
        self.loading = None;
        self.refresh();
    }

    fn forget_charts(&mut self) {
        self.charts = None;
        self.tail = None;
        self.loading = None;
        self.refresh();
    }

    fn charts_loaded(&mut self, loaded: Result<ChartsByTopic, HistoryError>) {
        self.loading = None;
        let tail = self.tail.take();
        self.charts = match loaded.map(|mut charts| charts.remove(&TypeId::of::<T>())) {
            Ok(Some(mut charts)) => {
                if let Some(tail) = tail {
                    charts.merge(tail);
                }
                Some(charts)
            }
            // In the present they fill up from here on, or go on. In the past there is only what the
            // snapshot came with.
            Ok(None) => self.charts.take().or(tail),
            Err(error) => {
                log::debug!("no long charts of {}: {error}", T::NAME);
                self.charts.take().or(tail)
            }
        };
        self.refresh();
    }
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
    pending_live: Rc<RefCell<HashMap<TypeId, (Timestamp, AnySnapshot)>>>,
    /// Retains the latest shown past moment so views subscribing while already in the past receive
    /// their recorded snapshot immediately.
    last_moment: Rc<RefCell<HashMap<TypeId, Option<AnySnapshot>>>>,
    live: Rc<Cell<bool>>,
    /// The past moment being shown.
    moment: Rc<Cell<Option<Timestamp>>>,
    span: Rc<Cell<ChartSpan>>,
    connection: Entity<ConnectionState>,
}

impl Global for Hub {}

/// A [`TypedEntry`] whose snapshot type is not known.
trait AnyEntry {
    fn as_any(&self) -> &dyn Any;
    fn demand(&self) -> &Demand;
    fn has_charts(&self) -> bool;
    /// Puts a snapshot of this entry's type in the topic, as it was measured at `time`.
    fn show_live(&self, snapshot: Option<AnySnapshot>, time: Timestamp, cx: &mut App);
    fn show_past(
        &self,
        snapshot: Option<AnySnapshot>,
        time: Timestamp,
        charts: Option<LongCharts>,
        cx: &mut App,
    );
    /// Loads what charts with samples of a `slot` are made of. They end at `moment`, or now if there
    /// is none, and then go on with what comes.
    fn load_charts(&self, slot: Duration, moment: Option<Timestamp>, cx: &mut App);
    fn forget_charts(&self, cx: &mut App);
}

struct TypedEntry<T> {
    topic: Entity<Topic<T>>,
    demand: Rc<Demand>,
}

impl<T: Recordable> AnyEntry for TypedEntry<T> {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn demand(&self) -> &Demand {
        &self.demand
    }

    fn has_charts(&self) -> bool {
        T::HAS_CHARTS
    }

    fn show_live(&self, snapshot: Option<AnySnapshot>, time: Timestamp, cx: &mut App) {
        self.topic.update(cx, |topic, cx| {
            topic.show_live(downcast(snapshot), time);
            cx.notify();
        });
    }

    fn show_past(
        &self,
        snapshot: Option<AnySnapshot>,
        time: Timestamp,
        charts: Option<LongCharts>,
        cx: &mut App,
    ) {
        self.topic.update(cx, |topic, cx| {
            topic.show_past(downcast(snapshot), time, charts);
            cx.notify();
        });
    }

    fn load_charts(&self, slot: Duration, moment: Option<Timestamp>, cx: &mut App) {
        if !T::HAS_CHARTS {
            return;
        }
        let backend = self.demand.backend.clone();
        self.topic.update(cx, |topic, cx| {
            // Until they are loaded, or if they cannot be, those there are still say more.
            let is_same = |charts: &LongCharts| charts.slot() == slot;
            let goes_on = moment.is_none() && topic.is_live;
            if !(goes_on && topic.charts.as_ref().is_some_and(is_same)) {
                topic.forget_charts();
            }
            topic.is_live = moment.is_none();
            topic.tail = moment.is_none().then(|| LongCharts::new::<T>(slot));
            let to = moment.unwrap_or_else(Timestamp::now);
            let load = cx
                .background_executor()
                .spawn(async move { backend.charts(&[TypeId::of::<T>()], to, slot) });
            topic.loading = Some(cx.spawn(async move |this, cx| {
                let loaded = load.await;
                // Fails only if nobody needs the topic anymore.
                let _ = this.update(cx, |topic, cx| {
                    topic.charts_loaded(loaded);
                    cx.notify();
                });
            }));
            cx.notify();
        });
    }

    fn forget_charts(&self, cx: &mut App) {
        self.topic.update(cx, |topic, cx| {
            topic.forget_charts();
            cx.notify();
        });
    }
}

fn downcast<T: Recordable>(snapshot: Option<AnySnapshot>) -> Option<Arc<T>> {
    snapshot?.downcast::<T>().ok()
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
    /// Whether every snapshot of the topic arrives, or would if the hub was live.
    fn is_followed(&self) -> bool {
        self.kept.get() || self.viewers.get() > 0
    }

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
            moment: Rc::default(),
            span: Rc::default(),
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

    /// Every entry whose charts follow the present or the moment shown.
    fn followed_entries(&self) -> Vec<(TypeId, Rc<dyn AnyEntry>)> {
        let topics = self.topics.borrow();
        let followed = topics
            .iter()
            .filter(|(_, entry)| entry.has_charts() && entry.demand().is_followed());
        followed.map(|(id, entry)| (*id, entry.clone())).collect()
    }

    /// How much time the charts in the snapshots show.
    pub fn set_chart_span(&self, span: ChartSpan, cx: &mut App) {
        if self.span.replace(span) == span {
            return;
        }
        let entries: Vec<_> = self.topics.borrow().values().cloned().collect();
        for entry in entries {
            entry.forget_charts(cx);
        }
        self.reload_charts(cx);
    }

    fn reload_charts(&self, cx: &mut App) {
        for (_, entry) in self.followed_entries() {
            self.load_charts(entry.as_ref(), cx);
        }
    }

    fn load_charts(&self, entry: &dyn AnyEntry, cx: &mut App) {
        let Some(slot) = self.span.get().slot() else {
            return;
        };
        let moment = self.moment.get();
        // On the way to the past, it is not known yet what they end at.
        if self.live.get() || moment.is_some() {
            entry.load_charts(slot, moment, cx);
        }
    }

    /// The topics that need long charts, and how long each sample of them stands for.
    pub fn wanted_charts(&self) -> Option<(Vec<TypeId>, Duration)> {
        let slot = self.span.get().slot()?;
        let entries = self.followed_entries().into_iter();
        Some((entries.map(|(id, _)| id).collect(), slot))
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
        let is_back = state == ConnectionState::Connected;
        let has_changed = self.connection.update(cx, |current, cx| {
            let has_changed = *current != state;
            if has_changed {
                *current = state;
                cx.notify();
            }
            has_changed
        });
        if has_changed && is_back {
            // With what was recorded meanwhile.
            self.reload_charts(cx);
        }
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
            Some(entry) => entry.show_live(Some(latest), Timestamp::now(), cx),
            None => {
                let latest = (Timestamp::now(), latest);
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
            self.moment.set(None);
        }
        for demand in self.demands.values() {
            demand.live.set(live);
            demand.update();
        }
        if live {
            for id in self.backend.topics() {
                self.apply(id, cx);
            }
            self.reload_charts(cx);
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
            entry.show_live(None, Timestamp::now(), cx);
            entry.forget_charts(cx);
        }
    }

    /// Shows a past moment in every topic, unless the hub has gone back to live meanwhile. `charts`
    /// are those that were loaded of [`Hub::wanted_charts`].
    pub fn show(&self, time: Timestamp, moment: Moment, mut charts: ChartsByTopic, cx: &mut App) {
        if self.live.get() {
            return;
        }
        self.moment.set(Some(time));
        // The span may have changed since.
        charts.retain(|_, charts| Some(charts.slot()) == self.span.get().slot());
        {
            let mut last = self.last_moment.borrow_mut();
            for (id, snapshot) in &moment {
                last.insert(*id, snapshot.clone());
            }
        }
        for (id, snapshot) in moment {
            let entry = self.topics.borrow().get(&id).cloned();
            if let Some(entry) = entry {
                let charts = charts.remove(&id);
                let has_charts = charts.is_some();
                let is_known = snapshot.is_some();
                entry.show_past(snapshot, time, charts, cx);
                if is_known && !has_charts && entry.demand().is_followed() {
                    self.load_charts(entry.as_ref(), cx);
                }
            }
        }
    }

    /// Shows that nothing is known, in every topic, unless the hub has gone back to live meanwhile.
    pub fn show_nothing(&self, time: Timestamp, cx: &mut App) {
        let topics = self.backend.topics().into_iter();
        let nothing = topics.map(|id| (id, None)).collect();
        self.show(time, nothing, HashMap::new(), cx);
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
        let is_new = !self.topics.borrow().contains_key(&id);
        let entry = self.entry_or_init::<T>(cx);
        // Until now it missed what came.
        let is_behind = is_new || !entry.demand.is_followed();
        let subscription = TopicSubscription {
            topic: entry.topic.clone(),
            _observer: cx.observe(&entry.topic, |_, _, cx| cx.notify()),
            _viewer: Viewer::new(entry.demand.clone()),
        };
        if is_behind {
            self.load_charts(entry.as_ref(), cx);
        }
        Some(subscription)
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
        let is_live = self.live.get();
        let (time, latest) = if is_live {
            let pending = self.pending_live.borrow_mut().remove(&id);
            pending.map_or((Timestamp::now(), None), |(time, it)| (time, Some(it)))
        } else {
            let shown = self.last_moment.borrow().get(&id).cloned();
            let time = self.moment.get().unwrap_or_else(Timestamp::now);
            (time, shown.flatten())
        };
        let entry = Rc::new(TypedEntry {
            topic: cx.new(|_| Topic::new(downcast::<T>(latest), time, is_live)),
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
        self.topic.read(cx).shown.clone()
    }

    /// Like [`Self::latest`], but as it was measured, without long charts. The last sample of its
    /// charts is then the current value, and not an average.
    pub fn plain(&self, cx: &App) -> Option<Arc<T>> {
        self.topic.read(cx).plain.clone()
    }

    /// When the charts of the [latest](Self::latest) snapshot are from.
    pub fn clock(&self, cx: &App) -> ChartClock {
        let topic = self.topic.read(cx);
        ChartClock {
            latest: topic.time,
            slot: topic.charts.as_ref().map(LongCharts::slot),
            is_live: topic.is_live,
        }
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
            let moment: Moment = vec![(TypeId::of::<T>(), Some(Arc::new(snapshot)))];
            self.show(Timestamp::now(), moment, HashMap::new(), cx);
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
    recordable!(B);

    impl Recordable for A {
        const NAME: &'static str = "A";
        const VERSION: u16 = 1;
        const HAS_CHARTS: bool = true;

        fn encode(&self, out: &mut Encoder) {
            out.integer(self.0.into());
        }

        fn decode(_: u16, input: &mut Decoder) -> Option<Self> {
            input.small_integer().map(Self)
        }

        fn chart_values(&self) -> Vec<(String, f32)> {
            vec![("value".into(), self.0 as f32)]
        }

        /// The sum of all samples, to show which there are.
        fn with_charts(&self, charts: &LongCharts) -> Option<Self> {
            let samples = charts.means("value")?;
            Some(Self(samples.iter().flatten().sum::<f32>() as u32))
        }
    }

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
        /// What was recorded an hour before the time asked for. An older agent cannot tell.
        charted: Mutex<Option<u32>>,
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

        fn charts(
            &self,
            topics: &[TypeId],
            to: Timestamp,
            slot: Duration,
        ) -> Result<ChartsByTopic, HistoryError> {
            assert_eq!(topics, [TypeId::of::<A>()]);
            let Some(recorded) = *self.charted.lock().unwrap() else {
                return Err(HistoryError::Unavailable("an older agent".into()));
            };
            let mut charts = LongCharts::new::<A>(slot);
            charts.add(
                to.before(Duration::from_secs(3600)),
                A(recorded).chart_values(),
            );
            Ok([(topics[0], charts)].into())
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
    fn long_charts_start_from_what_was_recorded(cx: &mut TestAppContext) {
        let (tx, rx) = async_channel::unbounded();
        let events = EventReceiver::Channel(rx);
        let backend = Arc::new(MockRemoteBackend {
            slot: Mutex::new(None),
            wanted: Mutex::new(false),
            history_error: Mutex::new(None),
            charted: Mutex::new(Some(100)),
        });
        let hub = cx.update(|cx| {
            monitor_design::init(cx);
            AppConfig::init(AppConfig::default(), cx);
            let hub = Hub::new(backend.clone(), cx);
            cx.set_global(hub.clone());
            TimeMachine::init(cx);
            hub
        });
        let (probe, cx) = cx.add_window_view(|_, cx| Probe::<A>::new(cx));
        let collect = |value, cx: &mut gpui::VisualTestContext| {
            *backend.slot.lock().unwrap() = Some(Arc::new(A(value)));
            tx.send_blocking(BackendEvent::Updated(TypeId::of::<A>()))
                .unwrap();
            cx.update(|_, cx| hub.deliver_next(&events, cx));
            cx.run_until_parked();
        };
        // What the charts have, and what it is now.
        let shown = |cx: &mut gpui::VisualTestContext| {
            cx.run_until_parked();
            probe.read_with(cx, |probe, cx| {
                let latest = probe.subscription.latest(cx).map(|it| it.0);
                (latest, probe.subscription.plain(cx).map(|it| it.0))
            })
        };
        collect(5, cx);
        assert_eq!(shown(cx), (Some(5), Some(5)));

        cx.update(|_, cx| hub.set_chart_span(ChartSpan::Day, cx));
        collect(5, cx);
        assert_eq!(shown(cx), (Some(105), Some(5)));
        let clock = probe.read_with(cx, |probe, cx| probe.subscription.clock(cx));
        assert_eq!((clock.slot, clock.is_live), (ChartSpan::Day.slot(), true));

        // The past has its own, without anything live.
        let machine = cx.update(|_, cx| TimeMachine::global(cx));
        let moment = Timestamp(1_000_000_000_000);
        machine.update(cx, |machine, cx| machine.go_to(moment, cx));
        assert_eq!(shown(cx), (Some(100), Some(7)));
        let clock = probe.read_with(cx, |probe, cx| probe.subscription.clock(cx));
        assert_eq!((clock.latest, clock.is_live), (moment, false));
        machine.update(cx, |machine, cx| machine.go_live(cx));
        collect(5, cx);
        assert_eq!(shown(cx), (Some(105), Some(5)));

        // An older agent has none to give. They fill up while the app is open.
        *backend.charted.lock().unwrap() = None;
        cx.update(|_, cx| hub.set_chart_span(ChartSpan::SixHours, cx));
        cx.run_until_parked();
        collect(8, cx);
        assert_eq!(shown(cx).1, Some(8));
        assert!(shown(cx).0.unwrap() < 100);

        cx.update(|_, cx| hub.set_chart_span(ChartSpan::Minute, cx));
        assert_eq!(shown(cx), (Some(8), Some(8)));
    }

    #[gpui::test]
    fn a_mock_backend_drives_connection_state_and_snapshots(cx: &mut TestAppContext) {
        let (tx, rx) = async_channel::unbounded();
        let events = EventReceiver::Channel(rx);
        let backend = Arc::new(MockRemoteBackend {
            slot: Mutex::new(None),
            wanted: Mutex::new(false),
            history_error: Mutex::new(Some(HistoryError::Disconnected("ssh closed".into()))),
            charted: Mutex::new(None),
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
