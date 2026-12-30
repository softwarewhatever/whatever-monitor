//! Shared headless telemetry core: owns the `Engine`, all OS collectors, optional `Recorder`,
//! live client fan-out, and history queries.

use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

use async_channel::{Sender, TrySendError};
use monitor_core::{
    AppListSnapshot, CpuSnapshot, DiskSnapshot, DockerSnapshot, Engine, ExternalSourcesSnapshot,
    GpuSnapshot, LoadFailureCollector, LoadFailureSnapshot, LongCharts, MemorySnapshot,
    ProcessListSnapshot, Recordable, SourceProbeResult, SourceSpec, SourcesList, SsdSnapshot,
    SubscriptionGuard, SystemSnapshot, Timestamp, TopicHandle, TrafficHistorySnapshot,
    WakeReceiver,
};
use monitor_history::{Limits, Recorder, Timeline};
use monitor_linux::{
    AppCollector, CpuCollector, DiskCollector, DockerCollector, GpuCollector, MemoryCollector,
    NetworkCollector, ProcessCollector, SsdCollector, SystemCollector, TrafficHistoryCollector,
};
use monitor_protocol::{
    AgentMessage, RawRecord, TrackRecords, encode_owner_snapshot, encode_snapshot,
};
use monitor_sources::{ExternalSourcesCollector, SourceStore};

type ClientSinks = Arc<Mutex<HashMap<u64, ClientSink>>>;

struct ClientSink {
    tx: Sender<AgentMessage>,
    /// Whether it may act on the machine, and so gets what that takes.
    is_owner: bool,
}

trait AnyAgentTopic: Send + Sync {
    fn subscribe(&self, client_id: u64, sink: ClientSink) -> SubscriptionGuard;
    fn unsubscribe(&self, client_id: u64);
    fn record_guard(&self) -> SubscriptionGuard;
    fn raw_records(&self, timeline: &Timeline, moment: Timestamp) -> Vec<RawRecord>;
    /// `None` if its snapshots have no charts.
    fn charts(&self, timeline: &Timeline, to: Timestamp, slot: Duration) -> Option<LongCharts>;
}

struct AgentTopic<T> {
    handle: TopicHandle<T>,
    sinks: ClientSinks,
}

impl<T: Recordable> AgentTopic<T> {
    fn new(handle: TopicHandle<T>) -> Self {
        let sinks: ClientSinks = Arc::new(Mutex::new(HashMap::new()));
        let sinks_for_tap = sinks.clone();
        handle.tap(move |snapshot| {
            let mut active = sinks_for_tap.lock().unwrap_or_else(PoisonError::into_inner);
            if active.is_empty() {
                return;
            }
            let now = Timestamp::now();
            let (mut for_owners, mut for_others) = (None, None);
            // A client that is slow for a while misses snapshots, but stays subscribed.
            active.retain(|_, sink| {
                let message = if sink.is_owner {
                    for_owners.get_or_insert_with(|| encode_owner_snapshot(now, snapshot))
                } else {
                    for_others.get_or_insert_with(|| encode_snapshot(now, snapshot))
                };
                !matches!(
                    sink.tx.try_send(message.clone()),
                    Err(TrySendError::Closed(_))
                )
            });
        });
        Self { handle, sinks }
    }
}

impl<T: Recordable> AnyAgentTopic for AgentTopic<T> {
    fn subscribe(&self, client_id: u64, sink: ClientSink) -> SubscriptionGuard {
        self.sinks
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(client_id, sink);
        self.handle.subscribe()
    }

    fn unsubscribe(&self, client_id: u64) {
        self.sinks
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&client_id);
    }

    fn record_guard(&self) -> SubscriptionGuard {
        self.handle.subscribe()
    }

    fn raw_records(&self, timeline: &Timeline, moment: Timestamp) -> Vec<RawRecord> {
        timeline
            .raw_records::<T>(moment)
            .into_iter()
            .map(|(timestamp, version, payload)| RawRecord {
                timestamp,
                version,
                payload,
            })
            .collect()
    }

    fn charts(&self, timeline: &Timeline, to: Timestamp, slot: Duration) -> Option<LongCharts> {
        T::HAS_CHARTS.then(|| timeline.charts::<T>(to, slot))
    }
}

pub struct AgentCore {
    _engine: Engine,
    _wakes: WakeReceiver,
    recorder: Option<Mutex<Recorder>>,
    /// Keep the collectors running for the recorder. Empty while it is off.
    record_guards: Mutex<Vec<SubscriptionGuard>>,
    sources: Arc<SourceStore>,
    timeline: Timeline,
    tracks: Vec<String>,
    topics: HashMap<String, Box<dyn AnyAgentTopic>>,
}

impl AgentCore {
    /// Creates an `AgentCore` with all built-in Linux collectors plus external Prometheus sources.
    ///
    /// When `history_dir` is `Some`, opens the persistent `Recorder`, which stays off until
    /// [`AgentCore::set_recording`]. When `None`, runs live-only. Collectors are gated by the demand
    /// of clients and of the recorder.
    pub fn new_with_all_collectors(
        history_dir: Option<PathBuf>,
        sources: Arc<SourceStore>,
    ) -> Arc<Self> {
        let mut engine_pair = Engine::new();
        let recorder = history_dir.map(|dir| Recorder::open(dir, Limits::default()));
        let timeline = recorder
            .as_ref()
            .map(|rec| rec.timeline().clone())
            .unwrap_or_default();
        let mut tracks = Vec::new();
        let mut topics: HashMap<String, Box<dyn AnyAgentTopic>> = HashMap::new();

        macro_rules! register {
            ($collector:expr) => {{
                let handle = engine_pair.0.register($collector);
                if let Some(rec) = &recorder {
                    rec.add_topic(&handle);
                }
                let name = register_name(&handle);
                tracks.push(name.to_owned());
                topics.insert(name.to_owned(), Box::new(AgentTopic::new(handle)));
            }};
        }

        register!(CpuCollector::new());
        register!(MemoryCollector::new());
        register!(GpuCollector::new());
        register!(DiskCollector::new());
        register!(SsdCollector::new());
        register!(NetworkCollector::new());
        register!(TrafficHistoryCollector::new());
        register!(SystemCollector::new());
        register!(AppCollector::new());
        register!(ProcessCollector::new());
        register!(DockerCollector::new());
        register!(ExternalSourcesCollector::new(sources.clone()));
        let load_failures = LoadFailureCollector::new(engine_pair.0.load_failures());
        register!(load_failures);

        Arc::new(Self {
            _engine: engine_pair.0,
            _wakes: engine_pair.1,
            recorder: recorder.map(Mutex::new),
            record_guards: Mutex::default(),
            sources,
            timeline,
            tracks,
            topics,
        })
    }

    #[cfg(test)]
    pub fn with_collector<C: monitor_core::Collector>(
        collector: C,
        history_dir: Option<PathBuf>,
        sources: Arc<SourceStore>,
    ) -> Arc<Self> {
        let (mut engine, wakes) = Engine::new();
        let recorder = history_dir.map(|dir| Recorder::open(dir, Limits::default()));
        let timeline = recorder
            .as_ref()
            .map(|rec| rec.timeline().clone())
            .unwrap_or_default();
        let handle = engine.register(collector);
        let sources_handle = engine.register(ExternalSourcesCollector::new(sources.clone()));
        if let Some(rec) = &recorder {
            rec.add_topic(&handle);
            rec.add_topic(&sources_handle);
        }
        let name = C::Output::NAME;
        let sources_name = ExternalSourcesSnapshot::NAME;
        let mut tracks = vec![name.to_owned()];
        let mut topics: HashMap<String, Box<dyn AnyAgentTopic>> = HashMap::new();
        topics.insert(name.to_owned(), Box::new(AgentTopic::new(handle)));
        if name != sources_name {
            tracks.push(sources_name.to_owned());
            topics.insert(
                sources_name.to_owned(),
                Box::new(AgentTopic::new(sources_handle)),
            );
        }
        Arc::new(Self {
            _engine: engine,
            _wakes: wakes,
            recorder: recorder.map(Mutex::new),
            record_guards: Mutex::default(),
            sources,
            timeline,
            tracks,
            topics,
        })
    }

    /// While it is on, every collector runs, even without any client. Does nothing without a history.
    pub fn set_recording(&self, on: bool) {
        let Some(recorder) = &self.recorder else {
            return;
        };
        let recorder = recorder.lock().unwrap_or_else(PoisonError::into_inner);
        recorder.set_recording(on);
        let mut guards = self
            .record_guards
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if !on {
            guards.clear();
        } else if guards.is_empty() {
            guards.extend(self.topics.values().map(|topic| topic.record_guard()));
        }
    }

    pub fn can_configure_sources(&self) -> bool {
        self.sources.can_configure()
    }

    pub fn list_sources(&self) -> SourcesList {
        self.sources.list()
    }

    pub fn upsert_source(
        &self,
        expected_hash: Option<&str>,
        source: SourceSpec,
    ) -> Result<String, String> {
        self.sources.upsert(expected_hash, source)
    }

    pub fn delete_source(&self, target: &str) -> Result<(), String> {
        self.sources.delete(target)
    }

    pub fn test_source(&self, source: &SourceSpec) -> SourceProbeResult {
        self.sources.probe(source)
    }

    pub fn tracks(&self) -> Vec<String> {
        self.tracks.clone()
    }

    pub fn history_start(&self) -> Option<Timestamp> {
        self.timeline.start()
    }

    pub fn subscribe_client(
        &self,
        client_id: u64,
        track: &str,
        tx: Sender<AgentMessage>,
        is_owner: bool,
    ) -> Option<SubscriptionGuard> {
        let sink = ClientSink { tx, is_owner };
        Some(self.topics.get(track)?.subscribe(client_id, sink))
    }

    pub fn unsubscribe_client(&self, client_id: u64, track: &str) {
        if let Some(topic) = self.topics.get(track) {
            topic.unsubscribe(client_id);
        }
    }

    pub fn disconnect_client(&self, client_id: u64) {
        for topic in self.topics.values() {
            topic.unsubscribe(client_id);
        }
    }

    pub fn survey(
        &self,
        from: Timestamp,
        to: Timestamp,
        levels_every_ms: Option<u64>,
    ) -> SurveyData {
        let recorded = self
            .timeline
            .stretches(from, to)
            .into_iter()
            .map(|stretch| (stretch.from, stretch.to))
            .collect();
        let levels = levels_every_ms
            .map(|ms| {
                let every = Duration::from_millis(ms.max(1));
                let usage = |cpu: &CpuSnapshot| Some(cpu.usage.as_ref()?.total / 100.);
                self.timeline.levels(from, to, every, usage)
            })
            .unwrap_or_default();
        SurveyData {
            history_start: self.timeline.start(),
            made: Timestamp::now(),
            recorded,
            levels,
        }
    }

    pub fn restore_moment(&self, moment: Timestamp) -> Vec<TrackRecords> {
        self.topics
            .iter()
            .filter_map(|(name, topic)| {
                let entries = topic.raw_records(&self.timeline, moment);
                (!entries.is_empty()).then(|| TrackRecords {
                    track: name.clone(),
                    entries,
                })
            })
            .collect()
    }

    pub fn charts(
        &self,
        tracks: &[String],
        to: Timestamp,
        slot_ms: u64,
    ) -> Vec<(String, LongCharts)> {
        let slot = Duration::from_millis(slot_ms.max(1));
        let charts = |track: &String| {
            let charts = self.topics.get(track)?.charts(&self.timeline, to, slot)?;
            Some((track.clone(), charts))
        };
        tracks.iter().filter_map(charts).collect()
    }
}

pub struct SurveyData {
    pub history_start: Option<Timestamp>,
    pub made: Timestamp,
    pub recorded: Vec<(Timestamp, Timestamp)>,
    pub levels: Vec<(Timestamp, f32)>,
}

fn register_name<T: Recordable>(_handle: &TopicHandle<T>) -> &'static str {
    T::NAME
}

// Keep imports referenced so the module documents the exact snapshot set.
const _: fn() = || {
    fn _check<T: Recordable>() {}
    _check::<CpuSnapshot>();
    _check::<MemorySnapshot>();
    _check::<GpuSnapshot>();
    _check::<DiskSnapshot>();
    _check::<SsdSnapshot>();
    _check::<TrafficHistorySnapshot>();
    _check::<SystemSnapshot>();
    _check::<AppListSnapshot>();
    _check::<ProcessListSnapshot>();
    _check::<DockerSnapshot>();
    _check::<ExternalSourcesSnapshot>();
    _check::<LoadFailureSnapshot>();
};
