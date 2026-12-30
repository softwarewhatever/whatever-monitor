//! The seam between data producers (local collectors or a remote agent) and the UI.

use std::{
    any::{Any, TypeId},
    collections::HashMap,
    fmt,
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

use async_channel::Receiver;
use monitor_core::{
    Collector, Control, ControlFailure, CpuSnapshot, Engine, LoadFailureRegister, LongCharts,
    Recordable, SourceProbeResult, SourceSpec, SourcesList, SubscriptionGuard, Timestamp,
    TopicHandle, WakeReceiver,
};
use monitor_history::{Recorder, Stretch, Timeline};
use monitor_linux::Controller;
use monitor_sources::SourceStore;

/// A type-erased snapshot, shared without copying between the backend, `Hub`, and views.
pub type AnySnapshot = Arc<dyn Any + Send + Sync>;

/// What every topic showed at one moment, by snapshot type.
pub type Moment = Vec<(TypeId, Option<AnySnapshot>)>;

/// The state of the connection to a [`Backend`]. Always [`ConnectionState::Connected`] for
/// [`LocalBackend`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectionState {
    Connecting,
    NeedsInstall {
        arch: Option<String>,
        outdated: Option<(u16, u16)>,
    },
    Installing(String),
    Connected,
    /// It was lost, or never made, for this reason. The backend keeps trying by itself.
    Reconnecting(String),
    /// It failed for a reason that trying again would not change.
    Disconnected(String),
}

/// An asynchronous notification emitted by a [`Backend`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BackendEvent {
    Updated(TypeId),
    Connection(ConnectionState),
}

/// Why a history query failed. Distinct from "nothing was recorded at that moment".
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HistoryError {
    Disconnected(String),
    Unavailable(String),
}

impl fmt::Display for HistoryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Disconnected(reason) => write!(f, "disconnected: {reason}"),
            Self::Unavailable(reason) => write!(f, "history unavailable: {reason}"),
        }
    }
}

impl std::error::Error for HistoryError {}

/// Why an external source RPC or local store operation failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourcesError {
    Disconnected(String),
    Rejected(String),
    Unavailable(String),
}

impl fmt::Display for SourcesError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Disconnected(reason) => write!(f, "disconnected: {reason}"),
            Self::Rejected(reason) => write!(f, "{reason}"),
            Self::Unavailable(reason) => write!(f, "sources unavailable: {reason}"),
        }
    }
}

impl std::error::Error for SourcesError {}

/// A part of the recordings to look at as a whole.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Survey {
    pub from: Timestamp,
    pub to: Timestamp,
    /// How long each level lasts, or `None` to do without them.
    pub levels_every: Option<Duration>,
}

/// When something was recorded, and how busy the machine was then.
pub struct Overview {
    pub survey: Survey,
    pub made: Timestamp,
    pub recorded: Vec<Stretch>,
    /// CPU usage from 0 to 1, by when each period starts.
    pub levels: Vec<(Timestamp, f32)>,
}

impl Overview {
    pub fn from_timeline(survey: Survey, timeline: &Timeline) -> Self {
        let Survey { from, to, .. } = survey;
        let usage = |cpu: &CpuSnapshot| Some(cpu.usage.as_ref()?.total / 100.);
        let levels = survey
            .levels_every
            .map(|every| timeline.levels(from, to, every, usage));
        Self {
            survey,
            made: Timestamp::now(),
            recorded: timeline.stretches(from, to),
            levels: levels.unwrap_or_default(),
        }
    }
}

/// Receives [`BackendEvent`]s from either an in-process [`Engine`] (with no extra thread) or an
/// [`async_channel`] used by remote backends and tests.
pub enum EventReceiver {
    Local(WakeReceiver),
    Channel(Receiver<BackendEvent>),
}

impl EventReceiver {
    pub async fn recv(&self) -> Option<BackendEvent> {
        match self {
            Self::Local(wakes) => wakes.recv().await.map(BackendEvent::Updated),
            Self::Channel(rx) => rx.recv().await.ok(),
        }
    }

    #[cfg(test)]
    pub fn recv_blocking(&self) -> Option<BackendEvent> {
        match self {
            Self::Local(wakes) => wakes.recv_blocking().map(BackendEvent::Updated),
            Self::Channel(rx) => rx.recv_blocking().ok(),
        }
    }
}

/// Source of live snapshots, history, and connection state for [`Hub`](crate::hub::Hub) and
/// [`TimeMachine`](crate::time_machine::TimeMachine).
///
/// Designed around the remote case first: history queries are fallible and meant to run off the UI
/// thread, and connection state is part of the contract.
pub trait Backend: Send + Sync + 'static {
    fn connection_state(&self) -> ConnectionState;

    /// Whether live system actions (such as ending a process) are disallowed on this backend.
    fn is_read_only(&self) -> bool;

    /// Does something to the machine. May take minutes, so do not call it on the UI thread.
    fn control(&self, control: Control) -> Result<(), ControlFailure>;

    /// Tries to connect at once, if there is a connection to be made.
    fn reconnect(&self) {}

    /// Whether this backend can produce snapshots of `topic`.
    fn has_topic(&self, topic: TypeId) -> bool;

    /// All topics this backend can produce.
    fn topics(&self) -> Vec<TypeId>;

    /// Tells the backend whether the UI currently wants live updates for `topic`.
    fn set_topic_wanted(&self, topic: TypeId, wanted: bool);

    /// Turns background recording on or off, if supported.
    fn set_recording(&self, recording: bool);

    /// Takes the latest buffered live snapshot for `topic`, if any.
    fn take_latest(&self, topic: TypeId) -> Option<AnySnapshot>;

    /// The oldest recorded moment available, if any.
    fn history_start(&self) -> Option<Timestamp>;

    /// Restores all topics at `moment`. May perform disk or network I/O.
    fn restore_moment(&self, moment: Timestamp) -> Result<Moment, HistoryError>;

    /// Surveys recorded stretches and activity levels. May perform disk or network I/O.
    fn survey(&self, survey: Survey) -> Result<Overview, HistoryError>;

    /// What charts of `topics` are made of that end at `to`, with samples of a `slot`. Leaves out
    /// the topics without charts. May perform disk or network I/O.
    fn charts(
        &self,
        topics: &[TypeId],
        to: Timestamp,
        slot: Duration,
    ) -> Result<HashMap<TypeId, LongCharts>, HistoryError>;

    /// Whether external source files (`sources.d/*.toml`) can be created, updated, or deleted on
    /// this host.
    fn can_configure_sources(&self) -> bool;

    /// Lists configured sources and any broken files inside `sources.d/`. May perform I/O.
    fn list_sources(&self) -> Result<SourcesList, SourcesError>;

    /// Atomically creates or updates `sources.d/<id>.toml`. Returns the new content hash.
    fn upsert_source(
        &self,
        expected_hash: Option<String>,
        source: SourceSpec,
    ) -> Result<String, SourcesError>;

    /// Deletes a healthy source (by `id`) or broken file (by `<name>.toml`).
    fn delete_source(&self, target: String) -> Result<(), SourcesError>;

    /// Runs a live scrape probe on the target host without saving.
    fn test_source(&self, source: SourceSpec) -> Result<SourceProbeResult, SourcesError>;

    #[cfg(test)]
    fn subscriber_count(&self, topic: TypeId) -> usize;
}

#[derive(Default)]
struct TopicDemand {
    client_wanted: bool,
    recording: bool,
    guard: Option<SubscriptionGuard>,
}

trait AnyLocalTopic: Send + Sync {
    fn set_client_wanted(&self, wanted: bool);
    fn set_recording(&self, recording: bool);
    fn take_latest(&self) -> Option<AnySnapshot>;
    fn restore(&self, timeline: &Timeline, time: Timestamp) -> Option<AnySnapshot>;
    fn charts(&self, timeline: &Timeline, to: Timestamp, slot: Duration) -> Option<LongCharts>;
    #[cfg(test)]
    fn subscriber_count(&self) -> usize;
}

struct LocalTopic<T> {
    handle: TopicHandle<T>,
    demand: Mutex<TopicDemand>,
}

impl<T: Recordable> LocalTopic<T> {
    fn new(handle: TopicHandle<T>) -> Self {
        Self {
            handle,
            demand: Mutex::default(),
        }
    }

    fn update_demand(&self, change: impl FnOnce(&mut TopicDemand)) {
        let mut demand = self.demand.lock().unwrap_or_else(PoisonError::into_inner);
        change(&mut demand);
        let wanted = demand.recording || demand.client_wanted;
        if !wanted {
            demand.guard = None;
        } else if demand.guard.is_none() {
            demand.guard = Some(self.handle.subscribe());
        }
    }
}

impl<T: Recordable> AnyLocalTopic for LocalTopic<T> {
    fn set_client_wanted(&self, wanted: bool) {
        self.update_demand(|demand| demand.client_wanted = wanted);
    }

    fn set_recording(&self, recording: bool) {
        self.update_demand(|demand| demand.recording = recording);
    }

    fn take_latest(&self) -> Option<AnySnapshot> {
        self.handle
            .take_latest()
            .map(|snapshot| snapshot as AnySnapshot)
    }

    fn restore(&self, timeline: &Timeline, time: Timestamp) -> Option<AnySnapshot> {
        timeline
            .restore::<T>(time)
            .map(|snapshot| Arc::new(snapshot) as AnySnapshot)
    }

    fn charts(&self, timeline: &Timeline, to: Timestamp, slot: Duration) -> Option<LongCharts> {
        T::HAS_CHARTS.then(|| timeline.charts::<T>(to, slot))
    }

    #[cfg(test)]
    fn subscriber_count(&self) -> usize {
        self.handle.subscriber_count()
    }
}

/// Builds a [`LocalBackend`] by registering collectors against an in-process [`Engine`] and
/// [`Recorder`].
pub struct LocalBackendBuilder {
    engine: Engine,
    wakes: WakeReceiver,
    recorder: Recorder,
    sources: Option<Arc<SourceStore>>,
    topics: HashMap<TypeId, Box<dyn AnyLocalTopic>>,
}

impl LocalBackendBuilder {
    pub fn load_failures(&self) -> LoadFailureRegister {
        self.engine.load_failures()
    }

    pub fn with_sources(mut self, sources: Arc<SourceStore>) -> Self {
        self.sources = Some(sources);
        self
    }

    pub fn register<C: Collector>(&mut self, collector: C) {
        let handle = self.engine.register(collector);
        self.recorder.add_topic(&handle);
        self.topics
            .insert(TypeId::of::<C::Output>(), Box::new(LocalTopic::new(handle)));
    }

    pub fn build(self) -> (Arc<LocalBackend>, EventReceiver) {
        let timeline = self.recorder.timeline().clone();
        let backend = Arc::new(LocalBackend {
            _engine: self.engine,
            recorder: Mutex::new(self.recorder),
            timeline,
            sources: self.sources,
            topics: self.topics,
        });
        (backend, EventReceiver::Local(self.wakes))
    }
}

/// In-process [`Backend`] backed directly by `monitor-core`'s [`Engine`] and `monitor-history`'s
/// [`Recorder`]. No serialization or network is involved.
pub struct LocalBackend {
    _engine: Engine,
    /// Wrapped in a `Mutex` because `Recorder` holds an `mpsc::SyncSender` (`Send`, not `Sync`).
    recorder: Mutex<Recorder>,
    /// Cloned out of `recorder` so history reads never contend with `set_recording`.
    timeline: Timeline,
    sources: Option<Arc<SourceStore>>,
    topics: HashMap<TypeId, Box<dyn AnyLocalTopic>>,
}

impl LocalBackend {
    pub fn builder(recorder: Recorder) -> LocalBackendBuilder {
        let (engine, wakes) = Engine::new();
        LocalBackendBuilder {
            engine,
            wakes,
            recorder,
            sources: None,
            topics: HashMap::new(),
        }
    }

    #[cfg(test)]
    pub fn timeline(&self) -> &Timeline {
        &self.timeline
    }
}

impl Backend for LocalBackend {
    fn connection_state(&self) -> ConnectionState {
        ConnectionState::Connected
    }

    fn is_read_only(&self) -> bool {
        false
    }

    fn control(&self, control: Control) -> Result<(), ControlFailure> {
        Controller::default().control(&control)
    }

    fn has_topic(&self, topic: TypeId) -> bool {
        self.topics.contains_key(&topic)
    }

    fn topics(&self) -> Vec<TypeId> {
        self.topics.keys().copied().collect()
    }

    fn set_topic_wanted(&self, topic: TypeId, wanted: bool) {
        if let Some(entry) = self.topics.get(&topic) {
            entry.set_client_wanted(wanted);
        }
    }

    fn set_recording(&self, recording: bool) {
        self.recorder
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .set_recording(recording);
        for entry in self.topics.values() {
            entry.set_recording(recording);
        }
    }

    fn take_latest(&self, topic: TypeId) -> Option<AnySnapshot> {
        self.topics.get(&topic)?.take_latest()
    }

    fn history_start(&self) -> Option<Timestamp> {
        self.timeline.start()
    }

    fn restore_moment(&self, moment: Timestamp) -> Result<Moment, HistoryError> {
        let loaded = self
            .topics
            .iter()
            .map(|(id, entry)| (*id, entry.restore(&self.timeline, moment)))
            .collect();
        Ok(loaded)
    }

    fn survey(&self, survey: Survey) -> Result<Overview, HistoryError> {
        Ok(Overview::from_timeline(survey, &self.timeline))
    }

    fn charts(
        &self,
        topics: &[TypeId],
        to: Timestamp,
        slot: Duration,
    ) -> Result<HashMap<TypeId, LongCharts>, HistoryError> {
        let charts = |id: &TypeId| {
            let charts = self.topics.get(id)?.charts(&self.timeline, to, slot)?;
            Some((*id, charts))
        };
        Ok(topics.iter().filter_map(charts).collect())
    }

    fn can_configure_sources(&self) -> bool {
        self.sources
            .as_ref()
            .is_some_and(|store| store.can_configure())
    }

    fn list_sources(&self) -> Result<SourcesList, SourcesError> {
        Ok(self
            .sources
            .as_ref()
            .map(|store| store.list())
            .unwrap_or_default())
    }

    fn upsert_source(
        &self,
        expected_hash: Option<String>,
        source: SourceSpec,
    ) -> Result<String, SourcesError> {
        let store = self
            .sources
            .as_ref()
            .ok_or_else(|| SourcesError::Unavailable("sources store is not configured".into()))?;
        store
            .upsert(expected_hash.as_deref(), source)
            .map_err(SourcesError::Rejected)
    }

    fn delete_source(&self, target: String) -> Result<(), SourcesError> {
        let store = self
            .sources
            .as_ref()
            .ok_or_else(|| SourcesError::Unavailable("sources store is not configured".into()))?;
        store.delete(&target).map_err(SourcesError::Rejected)
    }

    fn test_source(&self, source: SourceSpec) -> Result<SourceProbeResult, SourcesError> {
        let store = self
            .sources
            .as_ref()
            .ok_or_else(|| SourcesError::Unavailable("sources store is not configured".into()))?;
        Ok(store.probe(&source))
    }

    #[cfg(test)]
    fn subscriber_count(&self, topic: TypeId) -> usize {
        self.topics
            .get(&topic)
            .map_or(0, |entry| entry.subscriber_count())
    }
}
