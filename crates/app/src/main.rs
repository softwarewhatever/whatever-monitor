mod backend;
mod board;
mod config;
mod desktop_theme;
mod format;
mod hub;
mod layout;
mod persister;
mod platform;
mod remote_backend;
mod selection;
mod servers;
mod time_machine;
mod views;

use std::{env, path::PathBuf, sync::Arc, time::Duration};

use gpui::{
    App, Bounds, TitlebarOptions, WindowBackgroundAppearance, WindowBounds, WindowDecorations,
    WindowOptions, prelude::*, px, size,
};
use monitor_core::LoadFailureCollector;
use monitor_history::{Limits, Recorder};
use monitor_linux::{
    AppCollector, CpuCollector, DiskCollector, DockerCollector, GpuCollector, MemoryCollector,
    ProcessCollector, SsdCollector, SystemCollector,
};
use monitor_remote::Flatpak;
use monitor_sources::{ExternalSourcesCollector, SourceStore, default_local_sources_dir};

use crate::{
    backend::{Backend, EventReceiver, LocalBackend},
    config::AppConfig,
    hub::Hub,
    persister::Persister,
    platform::{NetworkCollector, TrafficHistoryCollector},
    remote_backend::RemoteBackend,
    servers::ServerManager,
    time_machine::TimeMachine,
    views::RootView,
};

const APP_NAME: &str = "Whatever Monitor";
/// Also the name of the desktop file and of the icon, which is how the desktop finds them.
const APP_ID: &str = "io.github.softwarewhatever.whatever-monitor";

fn main() {
    env_logger::init();
    let config_path = persister::config_path();
    // Before there is a window, so that the first frame already has the user's theme and layout.
    let config = config_path.as_deref().map(persister::load);
    gpui_platform::application()
        .with_assets(monitor_design::Assets)
        .run(move |cx: &mut App| {
            monitor_design::init(cx);
            AppConfig::init(config.unwrap_or_default(), cx);
            if let Some(path) = config_path {
                Persister::init(path, cx);
            }
            desktop_theme::init(cx);
            start_telemetry(cx);
            open_main_window(cx);
            cx.activate(true);
        });
}

fn start_telemetry(cx: &mut App) {
    let (backend, events): (Arc<dyn Backend>, _) = match Flatpak::current() {
        // From inside the sandbox there is not much to see.
        Some(flatpak) => {
            let (history, sources) = (history_dir(), default_local_sources_dir());
            let (backend, events) =
                RemoteBackend::run_local(move || flatpak.local_agent(&history, &sources));
            (backend, events)
        }
        None => {
            let (backend, events) = in_process_backend();
            (backend, events)
        }
    };
    let hub = Hub::new(backend, cx);
    cx.set_global(hub.clone());
    TimeMachine::init(cx);
    ServerManager::init(hub, events, cx);
}

fn in_process_backend() -> (Arc<LocalBackend>, EventReceiver) {
    let recorder = Recorder::open(history_dir(), Limits::default());
    let sources = SourceStore::open(default_local_sources_dir(), false, false);
    let mut builder = LocalBackend::builder(recorder).with_sources(sources.clone());
    builder.register(CpuCollector::new());
    builder.register(MemoryCollector::new());
    builder.register(GpuCollector::new());
    builder.register(DiskCollector::new());
    builder.register(SsdCollector::new());
    builder.register(NetworkCollector::new());
    builder.register(TrafficHistoryCollector::new());
    builder.register(SystemCollector::new());
    builder.register(AppCollector::new());
    builder.register(ProcessCollector::new());
    builder.register(DockerCollector::new());
    builder.register(ExternalSourcesCollector::new(sources));
    let load_failures = LoadFailureCollector::new(builder.load_failures());
    builder.register(load_failures);
    builder.build()
}

/// Where the XDG specification puts data like logs and history.
fn history_dir() -> PathBuf {
    let absolute = |name| {
        env::var_os(name)
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
    };
    absolute("XDG_STATE_HOME")
        .or_else(|| Some(absolute("HOME")?.join(".local/state")))
        .unwrap_or_else(env::temp_dir)
        .join("whatever-monitor/history")
}

fn open_main_window(cx: &mut App) {
    let bounds = Bounds::centered(None, size(px(960.), px(1040.)), cx);
    let window = cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: Some(size(px(800.), px(760.))),
            titlebar: Some(TitlebarOptions {
                title: Some(APP_NAME.into()),
                ..Default::default()
            }),
            // GNOME draws no title bar for Wayland apps, so there is one of our own.
            window_decorations: Some(WindowDecorations::Client),
            // For the rounded corners and the shadow.
            window_background: WindowBackgroundAppearance::Transparent,
            app_id: Some(APP_ID.into()),
            // Without focus, cap redraws at 60 fps. Charts, bars and gauges never need more than that.
            inactive_frame_interval: Some(Duration::from_micros(16_667)),
            ..Default::default()
        },
        |window, cx| cx.new(|cx| RootView::new(window, cx)),
    );
    cx.spawn(async move |_| {
        window.await.expect("failed to open the main window");
    })
    .detach();
}
