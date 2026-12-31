//! A [`Backend`] backed by a `whatever-monitor-agent` in another process: on a server, over SSH, or
//! on this machine, outside the sandbox that the app runs in.

use std::{
    any::TypeId,
    collections::{HashMap, VecDeque},
    process::Command,
    sync::{
        Arc, Condvar, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{SyncSender, sync_channel},
    },
    thread,
    time::{Duration, Instant},
};

use async_channel::{Receiver, Sender};

use monitor_core::{
    AppListSnapshot, Control, ControlFailure, CpuHistory, CpuSnapshot, DiskSnapshot,
    DockerSnapshot, ExternalSourcesSnapshot, FailureCause, GpuSnapshot, LoadFailureSnapshot,
    LongCharts, MemorySnapshot, NetworkSnapshot, ProcessListSnapshot, Recordable,
    SourceProbeResult, SourceSpec, SourcesList, SsdSnapshot, SystemSnapshot, Timestamp,
    TrafficHistorySnapshot,
};
use monitor_history::Stretch;
use monitor_protocol::{
    CHARTS_FEATURE, RawRecord, TrackRecords, decode_owner_snapshot, decode_snapshot,
};
use monitor_remote::{InstallReason, RemoteEvent, RemoteSession, SshTarget, retry_may_help};

use crate::backend::{
    AnySnapshot, Backend, BackendEvent, ConnectionState, EventReceiver, HistoryError, Moment,
    Overview, SourcesError, Survey,
};

const HISTORY_RPC_TIMEOUT: Duration = Duration::from_secs(15);

/// Docker may take five minutes to stop a container.
const CONTROL_TIMEOUT: Duration = Duration::from_secs(6 * 60);

/// How long to wait before each new attempt to connect. The last one repeats.
const RETRY_AFTER: [Duration; 6] = [
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(5),
    Duration::from_secs(10),
    Duration::from_secs(30),
    Duration::from_secs(60),
];
/// A connection that held this long was a good one, so the waits start over.
const STABLE_AFTER: Duration = Duration::from_secs(30);

trait AnyRemoteTopic: Send + Sync {
    fn name(&self) -> &'static str;
    /// `is_owner` is whether the agent lets this app act on the machine, and so sent what that takes.
    fn on_snapshot(
        &self,
        version: u16,
        timestamp: Timestamp,
        payload: &[u8],
        is_owner: bool,
    ) -> bool;
    fn take_latest(&self) -> Option<AnySnapshot>;
    fn restore_records(&self, entries: &[RawRecord]) -> Option<AnySnapshot>;
    /// Without a session, it is subscribed to once there is one.
    fn set_wanted(&self, session: Option<&RemoteSession>, wanted: bool);
    fn is_wanted(&self) -> bool;
}

/// The latest records, which the charts are made of.
struct Window<T> {
    records: VecDeque<(Timestamp, T)>,
    /// How many slots the charts had for the records from before these.
    dropped_slots: u64,
}

impl<T: Recordable> Window<T> {
    fn push(&mut self, time: Timestamp, sample: T) {
        // It may have been a while since a view last wanted them.
        let is_old = |(at, _): &(Timestamp, T)| time.since(*at) > T::LOOKBACK;
        let old = self.records.iter().take_while(|record| is_old(record));
        let excess = (self.records.len() + 1).saturating_sub(CpuHistory::LEN);
        let dropped = old.count().max(excess);
        if dropped > 0 {
            let before = T::chart_slots(self.records.make_contiguous());
            self.records.drain(..dropped);
            let left = T::chart_slots(self.records.make_contiguous());
            self.dropped_slots += before.saturating_sub(left);
        }
        self.records.push_back((time, sample));
    }
}

struct RemoteTopic<T> {
    slot: Mutex<Option<AnySnapshot>>,
    window: Mutex<Window<T>>,
    wanted: Mutex<bool>,
}

impl<T: Recordable> Default for RemoteTopic<T> {
    fn default() -> Self {
        Self {
            slot: Mutex::new(None),
            window: Mutex::new(Window {
                records: VecDeque::new(),
                dropped_slots: 0,
            }),
            wanted: Mutex::new(false),
        }
    }
}

impl<T: Recordable + Clone> AnyRemoteTopic for RemoteTopic<T> {
    fn name(&self) -> &'static str {
        T::NAME
    }

    fn on_snapshot(
        &self,
        version: u16,
        timestamp: Timestamp,
        payload: &[u8],
        is_owner: bool,
    ) -> bool {
        let sample = if is_owner {
            decode_owner_snapshot::<T>(version, payload)
        } else {
            decode_snapshot::<T>(version, payload)
        };
        let Some(sample) = sample else {
            log::warn!(
                "ignoring undecodable remote {} snapshot v{version}",
                T::NAME
            );
            return false;
        };
        let restored = if T::LOOKBACK.is_zero() {
            sample
        } else {
            let mut window = self.window.lock().unwrap_or_else(PoisonError::into_inner);
            let spacing = T::RECORD_EVERY.max(Duration::from_secs(1));
            let should_push = window.records.back().is_none_or(|(last, _)| {
                timestamp < *last || timestamp.since(*last) >= spacing * 9 / 10
            });
            if should_push {
                window.push(timestamp, sample.clone());
            }
            let mut records: Vec<(Timestamp, T)> = window.records.iter().cloned().collect();
            if !should_push {
                if let Some(last) = records.last_mut() {
                    *last = (timestamp, sample);
                } else {
                    records.push((timestamp, sample));
                }
            }
            let dropped_slots = window.dropped_slots;
            drop(window);
            let Some(mut restored) = T::restore(records) else {
                return false;
            };
            restored.add_dropped_slots(dropped_slots);
            restored
        };
        self.slot
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .replace(Arc::new(restored) as AnySnapshot)
            .is_none()
    }

    fn take_latest(&self) -> Option<AnySnapshot> {
        self.slot
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }

    fn restore_records(&self, entries: &[RawRecord]) -> Option<AnySnapshot> {
        let records: Vec<(Timestamp, T)> = entries
            .iter()
            .filter_map(|entry| {
                let sample = decode_snapshot::<T>(entry.version, &entry.payload)?;
                Some((entry.timestamp, sample))
            })
            .collect();
        T::restore(records).map(|snapshot| Arc::new(snapshot) as AnySnapshot)
    }

    fn set_wanted(&self, session: Option<&RemoteSession>, wanted: bool) {
        let mut current = self.wanted.lock().unwrap_or_else(PoisonError::into_inner);
        if *current == wanted {
            return;
        }
        *current = wanted;
        let Some(session) = session else {
            return;
        };
        if wanted {
            session.subscribe(T::NAME);
        } else {
            session.unsubscribe(T::NAME);
        }
    }

    fn is_wanted(&self) -> bool {
        *self.wanted.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The long charts of each track.
type ChartsByName = Vec<(String, LongCharts)>;

#[derive(Default)]
struct PendingRequests {
    surveys: HashMap<u64, SyncSender<Result<Overview, HistoryError>>>,
    moments: HashMap<u64, SyncSender<Result<Vec<TrackRecords>, HistoryError>>>,
    sources_list: HashMap<u64, SyncSender<Result<SourcesList, SourcesError>>>,
    upsert_source: HashMap<u64, SyncSender<Result<String, SourcesError>>>,
    delete_source: HashMap<u64, SyncSender<Result<(), SourcesError>>>,
    test_source: HashMap<u64, SyncSender<Result<SourceProbeResult, SourcesError>>>,
    controls: HashMap<u64, SyncSender<Result<(), ControlFailure>>>,
    charts: HashMap<u64, SyncSender<Result<ChartsByName, HistoryError>>>,
}

/// What the thread that keeps the connection was told to do.
#[derive(Default)]
struct Orders {
    /// For good: the backend is gone.
    stop: bool,
    /// Stay disconnected until told to connect.
    pause: bool,
    /// Try now, instead of waiting any longer.
    connect: bool,
}

/// What the backend shares with the thread that keeps its connection.
struct Link {
    /// Whether the agent runs on this machine and only for this app, which then decides what it does.
    is_local: bool,
    /// What the agent was last told, if it is up to the app.
    recording: Mutex<Option<bool>>,
    /// `None` while there is no connection, nor an attempt to make one.
    session: Mutex<Option<RemoteSession>>,
    orders: Mutex<Orders>,
    ordered: Condvar,
    state: Mutex<ConnectionState>,
    can_configure_sources: AtomicBool,
    /// Whether the agent is recent enough to know what long charts are made of.
    has_charts: AtomicBool,
    history_start: Mutex<Option<Timestamp>>,
    topics: HashMap<TypeId, Box<dyn AnyRemoteTopic>>,
    pending: Mutex<PendingRequests>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// How a connection, or the attempt to make one, ended.
enum Ending {
    NeedsInstall {
        arch: Option<String>,
        outdated: Option<(u16, u16)>,
    },
    Lost(String),
    /// Nobody listens to the backend anymore.
    Unheard,
}

impl Link {
    fn new(is_local: bool) -> Self {
        Self {
            is_local,
            recording: Mutex::new(None),
            session: Mutex::new(None),
            orders: Mutex::default(),
            ordered: Condvar::new(),
            state: Mutex::new(ConnectionState::Connecting),
            can_configure_sources: AtomicBool::new(false),
            has_charts: AtomicBool::new(false),
            history_start: Mutex::new(None),
            topics: RemoteBackend::register_topics(),
            pending: Mutex::default(),
        }
    }

    /// Gives an order that ends the current session.
    fn order(&self, change: impl FnOnce(&mut Orders)) {
        // Locked throughout, or this could close the new session that the order leads to.
        let session = lock(&self.session);
        change(&mut lock(&self.orders));
        self.ordered.notify_all();
        if let Some(session) = session.as_ref() {
            session.close();
        }
    }

    /// Waits until it is time to connect: after `delay`, or without one, only once told to. Returns
    /// whether it was told to, or `None` if the backend is gone.
    fn wait(&self, delay: Option<Duration>) -> Option<bool> {
        let until = delay.map(|delay| Instant::now() + delay);
        let mut orders = lock(&self.orders);
        loop {
            if orders.stop {
                return None;
            }
            if orders.connect {
                orders.connect = false;
                orders.pause = false;
                return Some(true);
            }
            let left = until.map(|until| until.saturating_duration_since(Instant::now()));
            orders = match left {
                Some(Duration::ZERO) if !orders.pause => return Some(false),
                Some(left) if !orders.pause => {
                    let waited = self.ordered.wait_timeout(orders, left);
                    waited.unwrap_or_else(PoisonError::into_inner).0
                }
                _ => {
                    let waited = self.ordered.wait(orders);
                    waited.unwrap_or_else(PoisonError::into_inner)
                }
            };
        }
    }

    /// Returns whether anyone heard it.
    fn set_state(&self, state: ConnectionState, events: &Sender<BackendEvent>) -> bool {
        *lock(&self.state) = state.clone();
        events
            .send_blocking(BackendEvent::Connection(state))
            .is_ok()
    }

    /// Keeps the connection for as long as the backend exists.
    fn keep(
        &self,
        connect: impl Fn() -> (RemoteSession, Receiver<RemoteEvent>),
        retry_after: &[Duration],
        events: &Sender<BackendEvent>,
    ) {
        let mut failures = 0;
        let mut delay = Some(Duration::ZERO);
        while let Some(was_told) = self.wait(delay) {
            if was_told {
                failures = 0;
                if !self.set_state(ConnectionState::Connecting, events) {
                    return;
                }
            }
            let (session, remote_events) = connect();
            {
                let mut slot = lock(&self.session);
                for topic in self.topics.values().filter(|topic| topic.is_wanted()) {
                    session.subscribe(topic.name());
                }
                if let Some(on) = *lock(&self.recording) {
                    session.set_recording(on);
                }
                // An order that came just before had no session to close yet.
                let orders = lock(&self.orders);
                if orders.stop || orders.pause {
                    session.close();
                }
                *slot = Some(session);
            }
            let mut connected_at = None;
            let ending = self.follow(&remote_events, &mut connected_at, events);
            let session = lock(&self.session).take();
            drop(session);

            let was_ordered = {
                let orders = lock(&self.orders);
                orders.pause || orders.stop || orders.connect
            };
            let reason = match &ending {
                Ending::Lost(reason) => reason.clone(),
                _ => "agent needs install".into(),
            };
            fail_all_pending(&self.pending, HistoryError::Disconnected(reason));
            if was_ordered {
                // Whoever ordered it knows better what goes on.
                delay = None;
                continue;
            }
            let (state, next) = match ending {
                Ending::Unheard => return,
                Ending::NeedsInstall { arch, outdated } => {
                    (ConnectionState::NeedsInstall { arch, outdated }, None)
                }
                // What was once accepted is not refused for good.
                Ending::Lost(reason) if connected_at.is_none() && !retry_may_help(&reason) => {
                    (ConnectionState::Disconnected(last_line(&reason)), None)
                }
                Ending::Lost(reason) => {
                    if connected_at.is_some_and(|at: Instant| at.elapsed() >= STABLE_AFTER) {
                        failures = 0;
                    }
                    let next = retry_after.get(failures).or(retry_after.last());
                    failures += 1;
                    (
                        ConnectionState::Reconnecting(last_line(&reason)),
                        next.copied(),
                    )
                }
            };
            delay = next;
            if !self.set_state(state, events) {
                return;
            }
        }
    }

    /// Passes on what a connection reports until it ends. Sets `connected_at` once it is made.
    fn follow(
        &self,
        remote_events: &Receiver<RemoteEvent>,
        connected_at: &mut Option<Instant>,
        events: &Sender<BackendEvent>,
    ) -> Ending {
        let by_name: HashMap<&'static str, TypeId> = self
            .topics
            .iter()
            .map(|(id, topic)| (topic.name(), *id))
            .collect();
        // Tracks the most recent Survey request parameters so responses rebuild `Overview`.
        let mut survey_meta: HashMap<u64, Survey> = HashMap::new();
        while let Ok(event) = remote_events.recv_blocking() {
            match event {
                RemoteEvent::Connected {
                    tracks,
                    history_start: start,
                    can_configure_sources: can_cfg,
                    ..
                } => {
                    self.can_configure_sources.store(can_cfg, Ordering::Relaxed);
                    let has_charts = tracks.iter().any(|track| track == CHARTS_FEATURE);
                    self.has_charts.store(has_charts, Ordering::Relaxed);
                    *lock(&self.history_start) = start;
                    *connected_at = Some(Instant::now());
                    if !self.set_state(ConnectionState::Connected, events) {
                        return Ending::Unheard;
                    }
                }
                RemoteEvent::Snapshot {
                    track,
                    version,
                    timestamp,
                    payload,
                } => {
                    let Some(&id) = by_name.get(track.as_str()) else {
                        continue;
                    };
                    let Some(topic) = self.topics.get(&id) else {
                        continue;
                    };
                    if topic.on_snapshot(version, timestamp, &payload, self.is_local)
                        && events.send_blocking(BackendEvent::Updated(id)).is_err()
                    {
                        return Ending::Unheard;
                    }
                }
                RemoteEvent::SurveyResponse {
                    request_id,
                    history_start: start,
                    made,
                    recorded,
                    levels,
                } => {
                    *lock(&self.history_start) = start;
                    let survey = survey_meta.remove(&request_id).unwrap_or(Survey {
                        from: made,
                        to: made,
                        levels_every: None,
                    });
                    let overview = Overview {
                        survey,
                        made,
                        recorded: recorded
                            .into_iter()
                            .map(|(from, to)| Stretch { from, to })
                            .collect(),
                        levels,
                    };
                    if let Some(waiter) = lock(&self.pending).surveys.remove(&request_id) {
                        let _ = waiter.send(Ok(overview));
                    }
                }
                RemoteEvent::MomentResponse {
                    request_id,
                    records,
                } => {
                    if let Some(waiter) = lock(&self.pending).moments.remove(&request_id) {
                        let _ = waiter.send(Ok(records));
                    }
                }
                RemoteEvent::SourcesListResponse { request_id, list } => {
                    if let Some(waiter) = lock(&self.pending).sources_list.remove(&request_id) {
                        let _ = waiter.send(Ok(list));
                    }
                }
                RemoteEvent::UpsertSourceResponse { request_id, result } => {
                    if let Some(waiter) = lock(&self.pending).upsert_source.remove(&request_id) {
                        let _ = waiter.send(result.map_err(SourcesError::Rejected));
                    }
                }
                RemoteEvent::DeleteSourceResponse { request_id, result } => {
                    if let Some(waiter) = lock(&self.pending).delete_source.remove(&request_id) {
                        let _ = waiter.send(result.map_err(SourcesError::Rejected));
                    }
                }
                RemoteEvent::TestSourceResponse { request_id, result } => {
                    if let Some(waiter) = lock(&self.pending).test_source.remove(&request_id) {
                        let _ = waiter.send(Ok(result));
                    }
                }
                RemoteEvent::ControlResponse { request_id, result } => {
                    if let Some(waiter) = lock(&self.pending).controls.remove(&request_id) {
                        let _ = waiter.send(result);
                    }
                }
                RemoteEvent::ChartsResponse { request_id, charts } => {
                    if let Some(waiter) = lock(&self.pending).charts.remove(&request_id) {
                        let _ = waiter.send(Ok(charts));
                    }
                }
                RemoteEvent::NeedsInstall { arch, reason } => {
                    let outdated = match reason {
                        InstallReason::Missing => None,
                        InstallReason::VersionMismatch { local, remote } => Some((local, remote)),
                    };
                    return Ending::NeedsInstall { arch, outdated };
                }
                RemoteEvent::Disconnected(reason) => return Ending::Lost(reason),
            }
        }
        Ending::Lost("connection closed".into())
    }
}

/// SSH ends with what went wrong, after any warnings.
fn last_line(reason: &str) -> String {
    let mut lines = reason.lines().map(str::trim);
    let last = lines.rfind(|line| !line.is_empty());
    last.unwrap_or(reason).to_owned()
}

/// Remote backend streaming all registered snapshot types over stdio, answering
/// Time Travel queries from the remote daemon's history store, and managing `sources.d/*.toml`.
///
/// It connects again by itself when the connection is lost. Whoever uses it keeps its topics
/// meanwhile, and they go on once it is back.
///
/// A server is read-only. An agent on this machine does all that the app would do by itself.
pub struct RemoteBackend {
    link: Arc<Link>,
    next_request_id: AtomicU64,
    /// Stands in for the connection, so that tests decide what happens to it.
    #[cfg(test)]
    pub events: Option<Sender<BackendEvent>>,
}

impl Drop for RemoteBackend {
    fn drop(&mut self) {
        self.stop();
    }
}

impl RemoteBackend {
    pub fn connect(target: SshTarget) -> (Arc<Self>, EventReceiver) {
        Self::keep_connected(
            false,
            move || RemoteSession::connect_ssh(target.clone()),
            &RETRY_AFTER,
        )
    }

    /// Runs an agent of its own on this machine, with the command that `agent` makes.
    pub fn run_local(agent: impl Fn() -> Command + Send + 'static) -> (Arc<Self>, EventReceiver) {
        Self::keep_connected(
            true,
            move || RemoteSession::connect_command(agent()),
            &RETRY_AFTER,
        )
    }

    /// Ends the connection for good, even if something still holds on to the backend.
    pub fn stop(&self) {
        self.link.order(|orders| orders.stop = true);
    }

    /// Ends the connection and stays without one until [`Backend::reconnect`].
    pub fn pause(&self) {
        self.link.order(|orders| {
            orders.pause = true;
            orders.connect = false;
        });
    }

    fn keep_connected(
        is_local: bool,
        connect: impl Fn() -> (RemoteSession, Receiver<RemoteEvent>) + Send + 'static,
        retry_after: &'static [Duration],
    ) -> (Arc<Self>, EventReceiver) {
        let (event_tx, event_rx) = async_channel::unbounded();
        let link = Arc::new(Link::new(is_local));
        let kept = link.clone();
        thread::Builder::new()
            .name("remote-backend".to_owned())
            .spawn(move || kept.keep(connect, retry_after, &event_tx))
            .expect("failed to spawn remote backend thread");
        let backend = Arc::new(Self {
            link,
            next_request_id: AtomicU64::new(1),
            #[cfg(test)]
            events: None,
        });
        (backend, EventReceiver::Channel(event_rx))
    }

    /// Never connects to anything, and has no thread: one could wake a test at any time.
    #[cfg(test)]
    pub fn disconnected(_: SshTarget) -> (Arc<Self>, EventReceiver) {
        let (events, event_rx) = async_channel::unbounded();
        let backend = Arc::new(Self {
            link: Arc::new(Link::new(false)),
            next_request_id: AtomicU64::new(1),
            events: Some(events),
        });
        (backend, EventReceiver::Channel(event_rx))
    }

    #[cfg(test)]
    pub fn is_stopped(&self) -> bool {
        lock(&self.link.orders).stop
    }

    #[cfg(test)]
    pub fn is_paused(&self) -> bool {
        lock(&self.link.orders).pause
    }

    /// Sends a request over the current connection.
    fn request(
        &self,
        send: impl FnOnce(&RemoteSession) -> Result<(), String>,
    ) -> Result<(), String> {
        match lock(&self.link.session).as_ref() {
            Some(session) => send(session),
            None => Err("not connected".to_owned()),
        }
    }

    fn register_topics() -> HashMap<TypeId, Box<dyn AnyRemoteTopic>> {
        let mut topics: HashMap<TypeId, Box<dyn AnyRemoteTopic>> = HashMap::new();
        macro_rules! add {
            ($ty:ty) => {
                topics.insert(TypeId::of::<$ty>(), Box::new(RemoteTopic::<$ty>::default()));
            };
        }
        add!(CpuSnapshot);
        add!(MemorySnapshot);
        add!(GpuSnapshot);
        add!(DiskSnapshot);
        add!(SsdSnapshot);
        add!(NetworkSnapshot);
        add!(TrafficHistorySnapshot);
        add!(SystemSnapshot);
        add!(AppListSnapshot);
        add!(ProcessListSnapshot);
        add!(DockerSnapshot);
        add!(ExternalSourcesSnapshot);
        add!(LoadFailureSnapshot);
        topics
    }
}

fn fail_all_pending(pending: &Mutex<PendingRequests>, error: HistoryError) {
    let source_err = match &error {
        HistoryError::Disconnected(reason) => SourcesError::Disconnected(reason.clone()),
        HistoryError::Unavailable(reason) => SourcesError::Unavailable(reason.clone()),
    };
    let mut pending = pending.lock().unwrap_or_else(PoisonError::into_inner);
    for (_, waiter) in pending.surveys.drain() {
        let _ = waiter.send(Err(error.clone()));
    }
    for (_, waiter) in pending.moments.drain() {
        let _ = waiter.send(Err(error.clone()));
    }
    for (_, waiter) in pending.charts.drain() {
        let _ = waiter.send(Err(error.clone()));
    }
    for (_, waiter) in pending.sources_list.drain() {
        let _ = waiter.send(Err(source_err.clone()));
    }
    for (_, waiter) in pending.upsert_source.drain() {
        let _ = waiter.send(Err(source_err.clone()));
    }
    for (_, waiter) in pending.delete_source.drain() {
        let _ = waiter.send(Err(source_err.clone()));
    }
    for (_, waiter) in pending.test_source.drain() {
        let _ = waiter.send(Err(source_err.clone()));
    }
    for (_, waiter) in pending.controls.drain() {
        let cause = FailureCause::Other(error.to_string());
        let _ = waiter.send(Err(ControlFailure::of_one(cause)));
    }
}

impl Backend for RemoteBackend {
    fn connection_state(&self) -> ConnectionState {
        lock(&self.link.state).clone()
    }

    fn is_read_only(&self) -> bool {
        !self.link.is_local
    }

    fn control(&self, control: Control) -> Result<(), ControlFailure> {
        if !self.link.is_local {
            return Err(ControlFailure::of_one(FailureCause::Denied));
        }
        let failure = |cause: &str| ControlFailure::of_one(FailureCause::Other(cause.to_owned()));
        let request_id = self.next_request_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = sync_channel(1);
        lock(&self.link.pending).controls.insert(request_id, tx);
        if let Err(error) = self.request(|session| session.request_control(request_id, control)) {
            lock(&self.link.pending).controls.remove(&request_id);
            return Err(failure(&error));
        }
        rx.recv_timeout(CONTROL_TIMEOUT).unwrap_or_else(|_| {
            lock(&self.link.pending).controls.remove(&request_id);
            Err(failure("it took too long"))
        })
    }

    /// Tries at once, whatever it is waiting for.
    fn reconnect(&self) {
        self.link.order(|orders| orders.connect = true);
    }

    fn has_topic(&self, topic: TypeId) -> bool {
        self.link.topics.contains_key(&topic)
    }

    fn topics(&self) -> Vec<TypeId> {
        self.link.topics.keys().copied().collect()
    }

    fn set_topic_wanted(&self, topic: TypeId, wanted: bool) {
        if let Some(entry) = self.link.topics.get(&topic) {
            // Locked throughout, so that a new session cannot miss it.
            let session = lock(&self.link.session);
            entry.set_wanted(session.as_ref(), wanted);
        }
    }

    /// A server records all the time, whoever looks.
    fn set_recording(&self, recording: bool) {
        if !self.link.is_local {
            return;
        }
        // Locked throughout, so that a new session cannot miss it.
        let session = lock(&self.link.session);
        *lock(&self.link.recording) = Some(recording);
        if let Some(session) = session.as_ref() {
            session.set_recording(recording);
        }
    }

    fn take_latest(&self, topic: TypeId) -> Option<AnySnapshot> {
        self.link.topics.get(&topic)?.take_latest()
    }

    fn history_start(&self) -> Option<Timestamp> {
        *lock(&self.link.history_start)
    }

    fn restore_moment(&self, moment: Timestamp) -> Result<Moment, HistoryError> {
        let request_id = self.next_request_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = sync_channel(1);
        lock(&self.link.pending).moments.insert(request_id, tx);
        if let Err(err) = self.request(|session| session.request_moment(request_id, moment)) {
            lock(&self.link.pending).moments.remove(&request_id);
            return Err(HistoryError::Disconnected(err));
        }
        let records = match rx.recv_timeout(HISTORY_RPC_TIMEOUT) {
            Ok(result) => result?,
            Err(_) => {
                lock(&self.link.pending).moments.remove(&request_id);
                return Err(HistoryError::Unavailable(
                    "timed out loading history".into(),
                ));
            }
        };
        let by_track: HashMap<&str, &[RawRecord]> = records
            .iter()
            .map(|track| (track.track.as_str(), track.entries.as_slice()))
            .collect();
        let moment = self
            .link
            .topics
            .iter()
            .map(|(id, topic)| {
                let snapshot = by_track
                    .get(topic.name())
                    .and_then(|entries| topic.restore_records(entries));
                (*id, snapshot)
            })
            .collect();
        Ok(moment)
    }

    fn survey(&self, survey: Survey) -> Result<Overview, HistoryError> {
        let request_id = self.next_request_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = sync_channel(1);
        lock(&self.link.pending).surveys.insert(request_id, tx);
        let levels_every_ms = survey.levels_every.map(|d| d.as_millis() as u64);
        if let Err(err) = self.request(|session| {
            session.request_survey(request_id, survey.from, survey.to, levels_every_ms)
        }) {
            lock(&self.link.pending).surveys.remove(&request_id);
            return Err(HistoryError::Disconnected(err));
        }
        match rx.recv_timeout(HISTORY_RPC_TIMEOUT) {
            Ok(Ok(mut overview)) => {
                overview.survey = survey;
                Ok(overview)
            }
            Ok(Err(err)) => Err(err),
            Err(_) => {
                lock(&self.link.pending).surveys.remove(&request_id);
                Err(HistoryError::Unavailable(
                    "timed out surveying history".into(),
                ))
            }
        }
    }

    fn charts(
        &self,
        topics: &[TypeId],
        to: Timestamp,
        slot: Duration,
    ) -> Result<HashMap<TypeId, LongCharts>, HistoryError> {
        if !self.link.has_charts.load(Ordering::Relaxed) {
            return Err(HistoryError::Unavailable(
                "the agent is from before there were long charts".into(),
            ));
        }
        let by_name: HashMap<&str, TypeId> = topics
            .iter()
            .filter_map(|id| Some((self.link.topics.get(id)?.name(), *id)))
            .collect();
        let tracks = by_name.keys().map(|name| (*name).to_owned()).collect();
        let request_id = self.next_request_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = sync_channel(1);
        lock(&self.link.pending).charts.insert(request_id, tx);
        let slot_ms = slot.as_millis() as u64;
        if let Err(error) =
            self.request(|session| session.request_charts(request_id, tracks, to, slot_ms))
        {
            lock(&self.link.pending).charts.remove(&request_id);
            return Err(HistoryError::Disconnected(error));
        }
        let charts = rx.recv_timeout(HISTORY_RPC_TIMEOUT).unwrap_or_else(|_| {
            lock(&self.link.pending).charts.remove(&request_id);
            Err(HistoryError::Unavailable("timed out loading charts".into()))
        })?;
        let charts = charts.into_iter();
        Ok(charts
            .filter_map(|(name, charts)| Some((*by_name.get(name.as_str())?, charts)))
            .collect())
    }

    fn can_configure_sources(&self) -> bool {
        self.link.can_configure_sources.load(Ordering::Relaxed)
    }

    fn list_sources(&self) -> Result<SourcesList, SourcesError> {
        let request_id = self.next_request_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = sync_channel(1);
        lock(&self.link.pending).sources_list.insert(request_id, tx);
        if let Err(err) = self.request(|session| session.request_list_sources(request_id)) {
            lock(&self.link.pending).sources_list.remove(&request_id);
            return Err(SourcesError::Disconnected(err));
        }
        rx.recv_timeout(HISTORY_RPC_TIMEOUT).unwrap_or_else(|_| {
            lock(&self.link.pending).sources_list.remove(&request_id);
            Err(SourcesError::Unavailable(
                "timed out listing sources".into(),
            ))
        })
    }

    fn upsert_source(
        &self,
        expected_hash: Option<String>,
        source: SourceSpec,
    ) -> Result<String, SourcesError> {
        let request_id = self.next_request_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = sync_channel(1);
        lock(&self.link.pending)
            .upsert_source
            .insert(request_id, tx);
        if let Err(err) =
            self.request(|session| session.request_upsert_source(request_id, expected_hash, source))
        {
            lock(&self.link.pending).upsert_source.remove(&request_id);
            return Err(SourcesError::Disconnected(err));
        }
        rx.recv_timeout(HISTORY_RPC_TIMEOUT).unwrap_or_else(|_| {
            lock(&self.link.pending).upsert_source.remove(&request_id);
            Err(SourcesError::Unavailable("timed out saving source".into()))
        })
    }

    fn delete_source(&self, target: String) -> Result<(), SourcesError> {
        let request_id = self.next_request_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = sync_channel(1);
        lock(&self.link.pending)
            .delete_source
            .insert(request_id, tx);
        if let Err(err) = self.request(|session| session.request_delete_source(request_id, target))
        {
            lock(&self.link.pending).delete_source.remove(&request_id);
            return Err(SourcesError::Disconnected(err));
        }
        rx.recv_timeout(HISTORY_RPC_TIMEOUT).unwrap_or_else(|_| {
            lock(&self.link.pending).delete_source.remove(&request_id);
            Err(SourcesError::Unavailable(
                "timed out deleting source".into(),
            ))
        })
    }

    fn test_source(&self, source: SourceSpec) -> Result<SourceProbeResult, SourcesError> {
        let request_id = self.next_request_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = sync_channel(1);
        lock(&self.link.pending).test_source.insert(request_id, tx);
        if let Err(err) = self.request(|session| session.request_test_source(request_id, source)) {
            lock(&self.link.pending).test_source.remove(&request_id);
            return Err(SourcesError::Disconnected(err));
        }
        rx.recv_timeout(HISTORY_RPC_TIMEOUT).unwrap_or_else(|_| {
            lock(&self.link.pending).test_source.remove(&request_id);
            Err(SourcesError::Unavailable("timed out testing source".into()))
        })
    }

    #[cfg(test)]
    fn subscriber_count(&self, topic: TypeId) -> usize {
        self.link
            .topics
            .get(&topic)
            .map_or(0, |entry| usize::from(entry.is_wanted()))
    }
}

#[cfg(test)]
mod tests {
    use std::{fs, path::Path, process::Command, sync::atomic::AtomicUsize};

    use monitor_protocol::{
        AgentMessage, ClientMessage, PROTOCOL_VERSION, encode_snapshot, write_agent_message,
        write_client_message, write_magic,
    };

    use super::*;
    use crate::views::testing::{
        fake_disks, fake_gpus, fake_memory, fake_network, fake_sources, fake_ssds,
    };
    use monitor_core::{CpuSensors, CpuUsage, SensorSamples};

    /// Runs `script` instead of SSH. It has what an agent says as `$0`, `$1` to write to, and how long
    /// the greeting of the client is as `$2`.
    fn session(script: &str, dir: &Path) -> (RemoteSession, Receiver<RemoteEvent>) {
        let mut greeting = Vec::new();
        write_magic(&mut greeting).unwrap();
        let version = PROTOCOL_VERSION;
        write_client_message(&mut greeting, &ClientMessage::Hello { version }).unwrap();
        let mut command = Command::new("sh");
        command
            .args(["-c", script])
            .args([dir.join("says"), dir.join("heard")])
            .arg(greeting.len().to_string());
        RemoteSession::connect_command(command)
    }

    #[test]
    fn a_lost_connection_is_made_again_unless_that_cannot_help() {
        const RETRY_AFTER: [Duration; 1] = [Duration::from_millis(1)];
        const REFUSED: &str = "echo 'warning' >&2; echo 'Connection refused' >&2; exit 255";
        const DROPS: &str = "head -c \"$2\" > /dev/null; cat \"$0\"";
        const STAYS: &str = "cat \"$0\"; exec cat > \"$1\"";
        const DENIED: &str = "echo 'Permission denied (publickey).' >&2; exit 255";
        const ATTEMPTS: [&str; 6] = [REFUSED, DROPS, STAYS, STAYS, DENIED, STAYS];

        let dir = tempfile::tempdir().unwrap();
        let mut says = Vec::new();
        write_magic(&mut says).unwrap();
        let welcome = AgentMessage::Welcome {
            version: PROTOCOL_VERSION,
            tracks: Vec::new(),
            read_only: true,
            history_start: None,
            can_configure_sources: true,
        };
        write_agent_message(&mut says, &welcome).unwrap();
        fs::write(dir.path().join("says"), says).unwrap();

        let attempts = Arc::new(AtomicUsize::new(0));
        let (counted, path) = (attempts.clone(), dir.path().to_owned());
        let (backend, events) = RemoteBackend::keep_connected(
            false,
            move || session(ATTEMPTS[counted.fetch_add(1, Ordering::SeqCst)], &path),
            &RETRY_AFTER,
        );
        backend.set_topic_wanted(TypeId::of::<MemorySnapshot>(), true);
        let EventReceiver::Channel(events) = events else {
            panic!("a remote backend has a channel");
        };
        let next = || match events.recv_blocking().unwrap() {
            BackendEvent::Connection(state) => state,
            BackendEvent::Updated(_) => panic!("the agent sent nothing"),
        };
        let reconnecting = |reason: &str| ConnectionState::Reconnecting(reason.into());

        assert_eq!(next(), reconnecting("Connection refused"));
        assert_eq!(next(), ConnectionState::Connected);
        assert_eq!(next(), reconnecting("connection closed"));
        assert_eq!(next(), ConnectionState::Connected);
        assert!(backend.can_configure_sources());
        let is_subscribed = || {
            let heard = fs::read(dir.path().join("heard")).unwrap_or_default();
            let name = MemorySnapshot::NAME.as_bytes();
            heard.windows(name.len()).any(|part| part == name)
        };
        let started = Instant::now();
        while !is_subscribed() {
            assert!(started.elapsed() < Duration::from_secs(10));
            thread::sleep(Duration::from_millis(5));
        }

        backend.pause();
        thread::sleep(Duration::from_millis(50));
        assert!(events.is_empty() && attempts.load(Ordering::SeqCst) == 3);
        assert!(matches!(
            backend.list_sources(),
            Err(SourcesError::Disconnected(_))
        ));
        backend.reconnect();
        assert_eq!(next(), ConnectionState::Connecting);
        assert_eq!(next(), ConnectionState::Connected);

        backend.reconnect();
        assert_eq!(next(), ConnectionState::Connecting);
        let denied = "Permission denied (publickey).";
        assert_eq!(next(), ConnectionState::Disconnected(denied.into()));
        thread::sleep(Duration::from_millis(50));
        assert_eq!(attempts.load(Ordering::SeqCst), 5, "it is not tried again");
        backend.reconnect();
        assert_eq!(next(), ConnectionState::Connecting);
        assert_eq!(next(), ConnectionState::Connected);

        drop(backend);
        assert!(events.recv_blocking().is_err(), "the thread ends");
    }

    #[test]
    fn only_an_agent_on_this_machine_is_told_what_to_do() {
        const STAYS: &str = "cat \"$0\"; exec cat > \"$1\"";
        let control = || Control::StartContainer("some-container".into());
        for is_local in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let mut says = Vec::new();
            write_magic(&mut says).unwrap();
            let welcome = AgentMessage::Welcome {
                version: PROTOCOL_VERSION,
                tracks: Vec::new(),
                read_only: !is_local,
                history_start: None,
                can_configure_sources: true,
            };
            write_agent_message(&mut says, &welcome).unwrap();
            fs::write(dir.path().join("says"), &says).unwrap();
            let mut recording = Vec::new();
            let message = ClientMessage::SetRecording { on: true };
            write_client_message(&mut recording, &message).unwrap();

            let path = dir.path().to_owned();
            let (backend, events) =
                RemoteBackend::keep_connected(is_local, move || session(STAYS, &path), &[]);
            assert_eq!(backend.is_read_only(), !is_local);
            // Also before there is a connection.
            backend.set_recording(true);
            assert!(matches!(
                events.recv_blocking(),
                Some(BackendEvent::Connection(ConnectionState::Connected))
            ));
            let heard = |part: &[u8]| {
                let heard = fs::read(dir.path().join("heard")).unwrap_or_default();
                heard.windows(part.len()).any(|heard| heard == part)
            };
            if !is_local {
                let failure = backend.control(control()).unwrap_err();
                assert_eq!(failure.cause, FailureCause::Denied);
                backend.set_topic_wanted(TypeId::of::<MemorySnapshot>(), true);
                wait_until(|| heard(MemorySnapshot::NAME.as_bytes()));
                assert!(!heard(&recording) && !heard(b"some-container"));
                continue;
            }
            wait_until(|| heard(&recording));
            let asked = backend.clone();
            let asking = thread::spawn(move || asked.control(control()));
            wait_until(|| heard(b"some-container"));
            let result = Err(ControlFailure::of_one(FailureCause::Missing));
            let waiter = lock(&backend.link.pending).controls.remove(&1).unwrap();
            waiter.send(result.clone()).unwrap();
            assert_eq!(asking.join().unwrap(), result);

            // Nobody waits for an agent that is gone.
            let asked = backend.clone();
            let asking = thread::spawn(move || asked.control(control()));
            wait_until(|| !lock(&backend.link.pending).controls.is_empty());
            backend.stop();
            let failure = asking.join().unwrap().unwrap_err();
            assert!(matches!(failure.cause, FailureCause::Other(_)));
        }
    }

    fn wait_until(condition: impl Fn() -> bool) {
        let started = Instant::now();
        while !condition() {
            assert!(started.elapsed() < Duration::from_secs(10), "took too long");
            thread::sleep(Duration::from_millis(5));
        }
    }

    /// Sends more samples than a chart has, with a pause, and checks that each one moves the charts on.
    /// `ends` are how many slots each chart says it ever had.
    fn check_that_full_charts_go_on<T: Recordable + Clone>(
        sample: impl Fn(usize) -> T,
        slots_of_a_pause: u64,
        ends: impl Fn(&T) -> Vec<u64>,
    ) {
        const PAUSE_BEFORE: usize = 30;
        let topic = RemoteTopic::<T>::default();
        let mut at = Timestamp(1_800_000_000_000);
        let mut previous: Option<Vec<u64>> = None;
        for index in 0..CpuHistory::LEN * 2 + 10 {
            let steps = if index == PAUSE_BEFORE { 10 } else { 1 };
            at = at.after(T::RECORD_EVERY * steps);
            let message = encode_snapshot(at, &sample(index));
            let AgentMessage::Snapshot {
                version, payload, ..
            } = message
            else {
                panic!("a snapshot is encoded as one");
            };
            topic.on_snapshot(version, at, &payload, false);
            let snapshot = topic.take_latest().expect("a snapshot");
            let snapshot = snapshot.downcast::<T>().expect("of its type");
            let ends = ends(&snapshot);
            assert!(!ends.is_empty(), "{} has charts", T::NAME);
            if let Some(previous) = previous.replace(ends.clone()) {
                let paused = if index == PAUSE_BEFORE {
                    slots_of_a_pause
                } else {
                    0
                };
                let expected: Vec<u64> = previous.iter().map(|end| end + 1 + paused).collect();
                assert_eq!(ends, expected, "{} at sample {index}", T::NAME);
            }
        }
    }

    #[test]
    fn charts_go_on_once_they_are_full() {
        // The first one has nothing to compare with yet, so its charts start a sample later.
        let cpu = |index| CpuSnapshot {
            info: Arc::default(),
            sensors: CpuSensors::default(),
            usage: (index > 0).then(|| CpuUsage {
                total: index as f32 % 100.,
                cores: Vec::new(),
            }),
            history: [].into(),
            core_history: Vec::new(),
            history_end: 0,
            temperatures: SensorSamples::default(),
            power: SensorSamples::default(),
        };
        check_that_full_charts_go_on(cpu, 1, |cpu| {
            vec![cpu.history_end, cpu.temperatures.end, cpu.power.end]
        });
        check_that_full_charts_go_on(
            |_| fake_memory(),
            1,
            |memory| vec![memory.history_end, memory.power.end],
        );
        check_that_full_charts_go_on(
            |_| fake_gpus(),
            1,
            |gpus| {
                let sensors = gpus.gpus.iter();
                let sensors = sensors.flat_map(|gpu| [gpu.temperatures.end, gpu.power.end]);
                sensors.chain([gpus.history_end]).collect()
            },
        );
        check_that_full_charts_go_on(|_| fake_disks(), 1, |disks| vec![disks.history_end]);
        check_that_full_charts_go_on(
            |_| fake_ssds(),
            1,
            |ssds| ssds.ssds.iter().map(|ssd| ssd.temperatures.end).collect(),
        );
        check_that_full_charts_go_on(|_| fake_network(), 1, |network| vec![network.history_end]);
        // These have no slot for a pause.
        check_that_full_charts_go_on(
            |_| fake_sources(),
            0,
            |sources| {
                let metrics = sources.sources.iter().flat_map(|source| &source.metrics);
                metrics.map(|metric| metric.history_end).collect()
            },
        );
    }

    #[test]
    fn samples_from_before_a_long_pause_are_forgotten() {
        let topic = RemoteTopic::<ExternalSourcesSnapshot>::default();
        let send = |at: Timestamp| {
            let message = encode_snapshot(at, &ExternalSourcesSnapshot::default());
            let AgentMessage::Snapshot {
                version, payload, ..
            } = message
            else {
                panic!("a snapshot is encoded as one");
            };
            topic.on_snapshot(version, at, &payload, false);
        };
        let now = Timestamp::now();
        send(now.before(ExternalSourcesSnapshot::LOOKBACK * 2));
        send(now.before(Duration::from_secs(5)));
        send(now);
        assert_eq!(lock(&topic.window).records.len(), 2);
    }
}
