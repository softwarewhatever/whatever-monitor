//! Keeps the local machine running and every configured remote server connected, and switches the
//! active [`Hub`] and [`TimeMachine`] between them.

use std::{
    collections::HashMap,
    rc::{Rc, Weak},
    sync::Arc,
};

use gpui::{App, Context, Entity, Global, Subscription, Task, prelude::*};
use monitor_remote::{InstallOptions, SshTarget};

use crate::{
    backend::{Backend, ConnectionState, EventReceiver},
    config::{AppConfig, LOCAL_SERVER_ID, RemoteServer, ServerEntry},
    hub::Hub,
    layout::Page,
    remote_backend::RemoteBackend,
    time_machine::TimeMachine,
};

/// A server whose connection is kept, whether or not it is the one being shown. It has the same hub
/// for as long as it exists, so views need not care when the connection is lost and made again.
struct Remote {
    address: String,
    hub: Hub,
    backend: Arc<RemoteBackend>,
    /// Installs or uninstalls its agent.
    agent_task: Option<Task<()>>,
    _events: Task<()>,
    _connection: Subscription,
}

impl Drop for Remote {
    fn drop(&mut self) {
        // Views and requests may hold on to the backend for a moment longer.
        self.backend.stop();
    }
}

type Connect = fn(SshTarget) -> (Arc<RemoteBackend>, EventReceiver);

/// Notifies whenever another machine is shown, or the connection to any of them changes.
pub struct ServerManager {
    local_hub: Hub,
    /// Keeps local event delivery alive even while viewing a remote server.
    _local_events: Option<Task<()>>,
    _local_connection: Subscription,
    connect: Connect,
    /// The machine that the global [`Hub`] is of.
    active_id: String,
    remotes: HashMap<String, Remote>,
    /// Gone once nobody chooses among the machines any more.
    choosing: Weak<()>,
    _config: Subscription,
}

/// While it exists, every configured machine is within reach. See [`ServerManager::reach_all`].
pub struct Reach {
    _choosing: Rc<()>,
}

struct GlobalServerManager(Entity<ServerManager>);

impl Global for GlobalServerManager {}

impl ServerManager {
    /// Needs `AppConfig` and `TimeMachine` already initialized.
    pub fn init(local_hub: Hub, local_events: EventReceiver, cx: &mut App) {
        let local_events = local_hub.spawn(local_events, cx);
        let connect = RemoteBackend::connect;
        Self::init_inner(local_hub, Some(local_events), connect, cx);
    }

    /// Its servers never connect to anything.
    #[cfg(test)]
    pub fn init_for_test(local_hub: Hub, cx: &mut App) {
        let connect = RemoteBackend::disconnected;
        Self::init_inner(local_hub, None, connect, cx);
    }

    fn init_inner(local_hub: Hub, local_events: Option<Task<()>>, connect: Connect, cx: &mut App) {
        let manager = cx.new(|cx| {
            let connection = local_hub.connection();
            let mut this = Self {
                local_hub,
                _local_events: local_events,
                _local_connection: Self::follow(&connection, cx),
                connect,
                active_id: LOCAL_SERVER_ID.to_owned(),
                remotes: HashMap::new(),
                choosing: Weak::new(),
                _config: cx.observe_global::<AppConfig>(Self::sync),
            };
            this.sync(cx);
            this
        });
        cx.set_global(GlobalServerManager(manager));
    }

    pub fn global(cx: &App) -> Entity<Self> {
        cx.global::<GlobalServerManager>().0.clone()
    }

    /// The hub of any machine, shown or not. `None` if no connection to it is kept.
    pub fn hub(&self, server_id: &str) -> Option<&Hub> {
        if server_id == LOCAL_SERVER_ID {
            Some(&self.local_hub)
        } else {
            Some(&self.remotes.get(server_id)?.hub)
        }
    }

    /// `None` if no connection to that machine is kept.
    pub fn connection_state(&self, server_id: &str, cx: &App) -> Option<ConnectionState> {
        Some(self.hub(server_id)?.connection_state(cx))
    }

    /// Connects to every machine, whatever the config says, to choose what to show of them.
    pub fn reach_all(cx: &mut App) -> Reach {
        let choosing = Rc::new(());
        Self::global(cx).update(cx, |this, cx| {
            this.choosing = Rc::downgrade(&choosing);
            this.sync(cx);
        });
        Reach {
            _choosing: choosing,
        }
    }

    /// Goes back to the connections that are needed, once a [`Reach`] is gone.
    pub fn release(cx: &mut App) {
        Self::global(cx).update(cx, Self::sync);
    }

    /// Connects to the selected server again, without waiting for the next attempt.
    pub fn reconnect(cx: &mut App) {
        let selected = cx.global::<AppConfig>().servers.selected.clone();
        Self::global(cx).update(cx, |this, cx| {
            this.sync(cx);
            if let Some(hub) = this.hub(&selected) {
                hub.backend().reconnect();
            }
        });
    }

    /// Installs the agent on the selected server.
    pub fn install_agent(arch: Option<String>, rebuild: bool, cx: &mut App) {
        let selected = cx.global::<AppConfig>().servers.selected.clone();
        Self::install_agent_for(selected, arch, rebuild, cx);
    }

    pub fn install_agent_for(server_id: String, arch: Option<String>, rebuild: bool, cx: &mut App) {
        let options = InstallOptions { arch, rebuild };
        Self::change_agent(
            server_id,
            "Preparing agent…",
            move |target, on_step| {
                monitor_remote::install_agent(target, options, |step| on_step(step.to_string()))
            },
            cx,
        );
    }

    pub fn uninstall_agent_for(server_id: String, remove_history: bool, cx: &mut App) {
        Self::change_agent(
            server_id,
            "Uninstalling agent…",
            move |target, on_step| {
                monitor_remote::uninstall_agent(target, remove_history, |step| {
                    on_step(step.to_string());
                })
            },
            cx,
        );
    }

    /// Selects a server, and shows how `change` gets on with its agent.
    fn change_agent(
        server_id: String,
        first_step: &str,
        change: impl FnOnce(&SshTarget, &dyn Fn(String)) -> Result<(), String> + Send + 'static,
        cx: &mut App,
    ) {
        enum Progress {
            Step(String),
            Done(Result<(), String>),
        }
        let manager = Self::global(cx);
        let target = Self::begin_change(&server_id, first_step, cx);
        let Some(target) = target else {
            return;
        };
        let (tx, rx) = async_channel::unbounded();
        std::thread::Builder::new()
            .name("remote-agent-change".to_owned())
            .spawn(move || {
                let result = change(&target, &|step| {
                    let _ = tx.send_blocking(Progress::Step(step));
                });
                let _ = tx.send_blocking(Progress::Done(result));
            })
            .expect("failed to spawn remote agent change thread");

        manager.update(cx, |this, cx| {
            let id = server_id.clone();
            let task = cx.spawn(async move |this, cx| {
                while let Ok(progress) = rx.recv().await {
                    let updated = this.update(cx, |this, cx| match progress {
                        Progress::Step(step) => {
                            if let Some(remote) = this.remotes.get(&id) {
                                let state = ConnectionState::Installing(step);
                                remote.hub.set_connection(state, cx);
                            }
                        }
                        Progress::Done(result) => this.end_change(&id, result, cx),
                    });
                    if updated.is_err() {
                        return;
                    }
                }
            });
            if let Some(remote) = this.remotes.get_mut(&server_id) {
                remote.agent_task = Some(task);
            }
        });
    }

    /// Selects a server and disconnects from it. Returns where its agent is, unless there is no such
    /// server or its agent is being changed already.
    fn begin_change(server_id: &str, first_step: &str, cx: &mut App) -> Option<SshTarget> {
        if cx.global::<AppConfig>().servers.selected != server_id {
            AppConfig::update(cx, |app| app.servers.selected = server_id.to_owned());
        }
        Self::global(cx).update(cx, |this, cx| {
            // The config is observed only once the caller is done, and there may be no connection to
            // this server yet.
            this.sync(cx);
            let remote = this.remotes.get(server_id)?;
            if remote.agent_task.is_some() {
                return None;
            }
            remote.backend.pause();
            let state = ConnectionState::Installing(first_step.to_owned());
            remote.hub.set_connection(state, cx);
            Some(SshTarget::new(remote.address.clone()))
        })
    }

    fn end_change(&mut self, server_id: &str, result: Result<(), String>, cx: &mut App) {
        let Some(remote) = self.remotes.get_mut(server_id) else {
            return;
        };
        remote.agent_task = None;
        match result {
            Ok(()) => remote.backend.reconnect(),
            Err(reason) => {
                let state = ConnectionState::Disconnected(reason);
                remote.hub.set_connection(state, cx);
            }
        }
    }

    /// Keeps the connections that the config asks for, and shows the machine it has selected.
    fn sync(&mut self, cx: &mut Context<Self>) {
        let app = cx.global::<AppConfig>();
        let servers = app.servers.clone();
        // The board shows several machines at once.
        let is_choosing = self.choosing.strong_count() > 0;
        let shows_board = app.layout.pages().any(Page::is_global);
        let is_beside =
            |id: &str| shows_board && (is_choosing || app.board.uses(id)) && id != servers.selected;
        let mut beside: Vec<_> = servers.all().into_iter().map(|entry| entry.id).collect();
        beside.retain(|id| is_beside(id));
        let mut kept = servers.remote.clone();
        kept.retain(|server| {
            servers.keep_connected || server.id == servers.selected || beside.contains(&server.id)
        });

        let before = self.remotes.len();
        self.remotes.retain(|id, remote| {
            kept.iter()
                .any(|server| server.id == *id && server.address == remote.address)
        });
        if self.active_id != LOCAL_SERVER_ID && !self.remotes.contains_key(&self.active_id) {
            self.active_id.clear();
        }
        let mut has_changed = self.remotes.len() != before;
        for server in kept {
            if !self.remotes.contains_key(&server.id) {
                let remote = self.add(&server, cx);
                self.remotes.insert(server.id, remote);
                has_changed = true;
            }
        }
        let span = cx.global::<AppConfig>().chart_span;
        self.local_hub.set_chart_span(span, cx);
        for remote in self.remotes.values() {
            remote.hub.set_chart_span(span, cx);
        }
        self.local_hub.keep_running(servers.keep_connected);
        for remote in self.remotes.values() {
            remote.hub.keep_running(servers.keep_connected);
        }

        let selected = if servers.is_local_selected() {
            LOCAL_SERVER_ID.to_owned()
        } else {
            servers.selected
        };
        if self.active_id != selected {
            self.show(selected, cx);
        }
        let beside = beside.iter().filter_map(|id| self.hub(id).cloned());
        let beside = beside.collect();
        TimeMachine::global(cx).update(cx, |machine, cx| machine.set_companions(beside, cx));
        if has_changed {
            cx.notify();
        }
    }

    fn add(&self, server: &RemoteServer, cx: &mut Context<Self>) -> Remote {
        let (backend, events) = (self.connect)(SshTarget::new(server.address.clone()));
        let hub = Hub::new(backend.clone(), cx);
        Remote {
            address: server.address.clone(),
            _events: hub.spawn(events, cx),
            _connection: Self::follow(&hub.connection(), cx),
            hub,
            backend,
            agent_task: None,
        }
    }

    fn follow(connection: &Entity<ConnectionState>, cx: &mut Context<Self>) -> Subscription {
        cx.observe(connection, |_, connection, cx| {
            if *connection.read(cx) == ConnectionState::Connected {
                TimeMachine::global(cx).update(cx, |machine, cx| machine.retry(cx));
            }
            cx.notify();
        })
    }

    fn show(&mut self, server_id: String, cx: &mut Context<Self>) {
        let hub = match self.remotes.get(&server_id) {
            Some(remote) => {
                // Nobody has asked for them since it was last shown.
                remote.hub.forget_unseen(cx);
                remote.hub.clone()
            }
            None => self.local_hub.clone(),
        };
        self.active_id = server_id;
        cx.set_global(hub.clone());
        TimeMachine::global(cx).update(cx, |machine, cx| machine.switch_to(hub, cx));
        cx.notify();
    }
}

/// The pages supported by the currently selected machine.
pub fn available_pages(_cx: &App) -> &'static [Page] {
    &Page::OF_MACHINE
}

/// The currently selected machine entry.
pub fn active_server(cx: &App) -> ServerEntry {
    let servers = &cx.global::<AppConfig>().servers;
    match servers.active_remote() {
        Some(remote) => ServerEntry {
            id: remote.id.clone(),
            name: remote.name.clone(),
            address: Some(remote.address.clone()),
            is_local: false,
        },
        None => ServerEntry {
            id: LOCAL_SERVER_ID.to_owned(),
            name: crate::config::LOCAL_SERVER_NAME.to_owned(),
            address: None,
            is_local: true,
        },
    }
}

#[cfg(test)]
mod tests {
    use std::any::TypeId;

    use gpui::TestAppContext;
    use monitor_core::{CpuSnapshot, GpuSnapshot, Timestamp};

    use super::*;
    use crate::{
        backend::{Backend, BackendEvent},
        hub::TopicSubscription,
        views::testing::{fake_app, fake_gpus},
    };

    struct Viewer {
        _cpu: TopicSubscription<CpuSnapshot>,
    }

    fn viewer(cx: &mut App) -> Entity<Viewer> {
        let hub = cx.global::<Hub>().clone();
        cx.new(|cx| Viewer {
            _cpu: hub.subscribe(cx),
        })
    }

    /// Adds two servers and shows the local machine. Returns their IDs.
    fn two_servers(cx: &mut TestAppContext) -> [String; 2] {
        let ids = cx.update(|cx| {
            let mut ids = [String::new(), String::new()];
            AppConfig::update(cx, |app| {
                ids = ["one@test", "two@test"]
                    .map(|address| app.servers.add(String::new(), address.into()));
                app.servers.selected = LOCAL_SERVER_ID.to_owned();
                app.servers.keep_connected = true;
            });
            ids
        });
        cx.run_until_parked();
        ids
    }

    fn select(id: &str, cx: &mut TestAppContext) {
        cx.update(|cx| AppConfig::update(cx, |app| app.servers.selected = id.to_owned()));
        cx.run_until_parked();
    }

    fn backend(id: &str, cx: &mut TestAppContext) -> Option<Arc<RemoteBackend>> {
        cx.update(|cx| {
            let manager = ServerManager::global(cx).read(cx);
            manager.remotes.get(id).map(|remote| remote.backend.clone())
        })
    }

    fn state(id: &str, cx: &mut TestAppContext) -> Option<ConnectionState> {
        cx.update(|cx| ServerManager::global(cx).read(cx).connection_state(id, cx))
    }

    fn report(id: &str, state: ConnectionState, cx: &mut TestAppContext) {
        let events = backend(id, cx).unwrap().events.clone().unwrap();
        events
            .try_send(BackendEvent::Connection(state))
            .expect("the hub still listens");
        cx.run_until_parked();
    }

    #[gpui::test]
    fn every_server_stays_connected_whichever_is_shown(cx: &mut TestAppContext) {
        let _app = cx.update(fake_app);
        let [one, two] = two_servers(cx);
        let before = [&one, &two].map(|id| backend(id, cx).expect("it is not even selected"));
        report(&one, ConnectionState::Connected, cx);
        report(&two, ConnectionState::Reconnecting("refused".into()), cx);
        assert_eq!(state(&one, cx), Some(ConnectionState::Connected));
        assert_eq!(
            state(&two, cx),
            Some(ConnectionState::Reconnecting("refused".into()))
        );

        for id in [one.as_str(), two.as_str(), LOCAL_SERVER_ID, one.as_str()] {
            select(id, cx);
        }
        for (id, before) in [&one, &two].into_iter().zip(&before) {
            assert!(Arc::ptr_eq(&backend(id, cx).unwrap(), before));
            assert!(!before.is_stopped());
        }
        assert_eq!(state(&one, cx), Some(ConnectionState::Connected));

        cx.update(|cx| AppConfig::update(cx, |app| app.servers.remove(&one)));
        cx.run_until_parked();
        assert!(before[0].is_stopped() && !before[1].is_stopped());
        assert_eq!(state(&one, cx), None);
        assert!(!cx.update(|cx| cx.global::<Hub>().is_read_only()));
    }

    #[gpui::test]
    fn only_the_shown_server_is_connected_if_the_others_should_not_be(cx: &mut TestAppContext) {
        let _app = cx.update(fake_app);
        let [one, two] = two_servers(cx);
        cx.update(|cx| AppConfig::update(cx, |app| app.servers.keep_connected = false));
        cx.run_until_parked();
        assert!(backend(&one, cx).is_none() && backend(&two, cx).is_none());
        select(&one, cx);
        assert!(backend(&one, cx).is_some() && backend(&two, cx).is_none());
        select(&two, cx);
        assert!(backend(&one, cx).is_none() && backend(&two, cx).is_some());
    }

    #[gpui::test]
    fn views_keep_their_topics_when_the_connection_comes_back(cx: &mut TestAppContext) {
        let _app = cx.update(fake_app);
        let [one, _] = two_servers(cx);
        select(&one, cx);
        // Or else its topics are wanted anyway.
        cx.update(|cx| AppConfig::update(cx, |app| app.servers.keep_connected = false));
        cx.run_until_parked();
        let viewer = cx.update(viewer);
        let wanted = |cx: &mut TestAppContext| {
            backend(&one, cx)
                .unwrap()
                .subscriber_count(TypeId::of::<CpuSnapshot>())
        };
        report(&one, ConnectionState::Connected, cx);
        assert_eq!(wanted(cx), 1);
        report(&one, ConnectionState::Reconnecting("lost".into()), cx);
        cx.update(ServerManager::reconnect);
        report(&one, ConnectionState::Connected, cx);
        assert_eq!(wanted(cx), 1);
        cx.update(|_| drop(viewer));
        cx.run_until_parked();
        assert_eq!(wanted(cx), 0);
    }

    #[gpui::test]
    fn everything_keeps_running_whichever_machine_is_shown(cx: &mut TestAppContext) {
        let (local, _app, _events) = cx.update(fake_app);
        let [one, _] = two_servers(cx);
        let running = |id: &str, cx: &mut TestAppContext| {
            let backend = backend(id, cx).unwrap();
            let topics = backend.topics();
            let count = |topic: &TypeId| backend.subscriber_count(*topic);
            topics.iter().filter(|topic| count(topic) > 0).count() == topics.len()
        };
        assert!(running(&one, cx), "it was never shown");
        assert_eq!(local.subscriber_count::<CpuSnapshot>(), 1);
        select(&one, cx);
        assert_eq!(local.subscriber_count::<CpuSnapshot>(), 1);

        // Its charts must have no gap when it comes back from the past.
        cx.update(|cx| {
            TimeMachine::global(cx).update(cx, |machine, cx| machine.go_to(Timestamp::now(), cx));
        });
        cx.run_until_parked();
        assert!(running(&one, cx));

        // What was measured is still there without asking again.
        struct Gpus(TopicSubscription<GpuSnapshot>);
        let hub = cx.update(|cx| cx.global::<Hub>().clone());
        let view = |cx: &mut App| cx.new(|cx| Gpus(hub.subscribe(cx)));
        let before = cx.update(view);
        cx.update(|cx| hub.show_one(fake_gpus(), cx));
        cx.update(|_| drop(before));
        select(LOCAL_SERVER_ID, cx);
        select(&one, cx);
        let after = cx.update(view);
        assert!(after.read_with(cx, |gpus, cx| gpus.0.latest(cx).is_some()));

        cx.update(|cx| {
            drop(after);
            AppConfig::update(cx, |app| app.servers.keep_connected = false);
        });
        cx.run_until_parked();
        assert!(!running(&one, cx));
        assert_eq!(local.subscriber_count::<CpuSnapshot>(), 0);
    }

    #[gpui::test]
    fn the_agent_is_changed_on_the_server_that_was_meant(cx: &mut TestAppContext) {
        let _app = cx.update(fake_app);
        let [one, two] = two_servers(cx);
        select(&one, cx);
        // All in one go, as in a click on the other server's menu.
        let target = cx.update(|cx| ServerManager::begin_change(&two, "Uninstalling", cx));
        assert_eq!(target.unwrap().address, "two@test");
        assert!(backend(&two, cx).unwrap().is_paused());
        assert!(!backend(&one, cx).unwrap().is_paused());
        assert_eq!(
            state(&two, cx),
            Some(ConnectionState::Installing("Uninstalling".into()))
        );

        // The user may look at something else meanwhile.
        select(&one, cx);
        cx.update(|cx| {
            ServerManager::global(cx).update(cx, |this, cx| {
                this.end_change(&two, Err("no space".into()), cx);
            });
        });
        assert_eq!(
            state(&two, cx),
            Some(ConnectionState::Disconnected("no space".into()))
        );
        assert_eq!(state(&one, cx), Some(ConnectionState::Connecting));

        let local = cx.update(|cx| ServerManager::begin_change(LOCAL_SERVER_ID, "", cx));
        assert_eq!(local, None);
    }

    #[gpui::test]
    fn the_machines_on_the_board_go_to_the_past_together(cx: &mut TestAppContext) {
        let (local, _app, _events) = cx.update(fake_app);
        let [one, two] = two_servers(cx);
        let show = |page, cx: &mut TestAppContext| {
            cx.update(|cx| AppConfig::update(cx, |app| app.layout.show_alone(page)));
            cx.run_until_parked();
        };
        cx.update(|cx| {
            AppConfig::update(cx, |app| {
                app.board.toggle(0, &one, crate::board::Reading::Cpu)
            });
        });
        show(Page::Expressiveness, cx);
        let hub = |id: &str, cx: &mut TestAppContext| {
            cx.update(|cx| ServerManager::global(cx).read(cx).hub(id).unwrap().clone())
        };
        let (hub_one, hub_two) = (hub(&one, cx), hub(&two, cx));
        let goes_along = |hub: &Hub, cx: &mut TestAppContext| {
            cx.update(|cx| TimeMachine::global(cx).read(cx).takes_along(hub))
        };
        assert!(goes_along(&local, cx) && goes_along(&hub_one, cx));
        assert!(!goes_along(&hub_two, cx), "nothing of it is shown");

        struct Gpus(TopicSubscription<GpuSnapshot>);
        let view = cx.update(|cx| cx.new(|cx| Gpus(hub_one.subscribe(cx))));
        let is_known =
            |cx: &mut TestAppContext| view.read_with(cx, |view, cx| view.0.latest(cx).is_some());
        // As if it had been measured.
        cx.update(|cx| {
            hub_one.set_live(false, cx);
            hub_one.show_one(fake_gpus(), cx);
            hub_one.set_live(true, cx);
        });
        assert!(is_known(cx));
        cx.update(|cx| {
            TimeMachine::global(cx).update(cx, |machine, cx| machine.go_to(Timestamp::now(), cx));
        });
        cx.run_until_parked();
        assert!(
            !is_known(cx),
            "without a connection, nothing is known of it"
        );

        // On a page of one machine, the others are in the present again.
        show(Page::Cpu, cx);
        assert!(goes_along(&local, cx) && !goes_along(&hub_one, cx));
        cx.update(|cx| hub_one.show_one(fake_gpus(), cx));
        assert!(!is_known(cx), "it is live");
        show(Page::Expressiveness, cx);
        cx.update(|cx| hub_one.show_one(fake_gpus(), cx));
        assert!(is_known(cx), "it is in the past, although it came later");

        select(&two, cx);
        let is_past = cx.update(|cx| TimeMachine::global(cx).read(cx).moment().is_some());
        assert!(!is_past);
        assert!(!goes_along(&local, cx) && goes_along(&hub_one, cx));
    }

    #[gpui::test]
    fn a_machine_left_in_the_past_is_live_when_shown_again(cx: &mut TestAppContext) {
        let (hub, _app, _events) = cx.update(fake_app);
        let [one, _] = two_servers(cx);
        cx.update(|cx| {
            TimeMachine::global(cx).update(cx, |machine, cx| machine.go_to(Timestamp::now(), cx));
        });
        cx.run_until_parked();
        select(&one, cx);
        select(LOCAL_SERVER_ID, cx);
        let _viewer = cx.update(viewer);
        // Only a live hub wants anything.
        assert_eq!(hub.subscriber_count::<CpuSnapshot>(), 1);
    }
}
