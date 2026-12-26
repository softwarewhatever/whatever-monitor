mod board;
mod config;
mod format;
mod hub;
mod layout;
mod persister;
mod platform;
mod selection;
mod time_machine;
mod views;

use std::{env, path::PathBuf};

use gpui::{
    App, Bounds, TitlebarOptions, WindowBackgroundAppearance, WindowBounds, WindowDecorations,
    WindowOptions, prelude::*, px, size,
};
use monitor_core::{Engine, LoadFailureCollector};
use monitor_history::{Limits, Recorder};
use monitor_linux::{
    AppCollector, CpuCollector, DiskCollector, DockerCollector, GpuCollector, MemoryCollector,
    ProcessCollector, SsdCollector, SystemCollector,
};

use crate::{
    config::AppConfig,
    hub::Hub,
    persister::Persister,
    platform::{NetworkCollector, TrafficHistoryCollector},
    time_machine::TimeMachine,
    views::RootView,
};

const APP_NAME: &str = "Whatever Monitor";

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
            start_telemetry(cx);
            open_main_window(cx);
            cx.activate(true);
        });
}

fn start_telemetry(cx: &mut App) {
    let recorder = Recorder::open(history_dir(), Limits::default());
    let (mut engine, wakes) = Engine::new();
    let mut hub = Hub::default();
    hub.register(&mut engine, &recorder, CpuCollector::new(), cx);
    hub.register(&mut engine, &recorder, MemoryCollector::new(), cx);
    hub.register(&mut engine, &recorder, GpuCollector::new(), cx);
    hub.register(&mut engine, &recorder, DiskCollector::new(), cx);
    hub.register(&mut engine, &recorder, SsdCollector::new(), cx);
    hub.register(&mut engine, &recorder, NetworkCollector::new(), cx);
    hub.register(&mut engine, &recorder, TrafficHistoryCollector::new(), cx);
    hub.register(&mut engine, &recorder, SystemCollector::new(), cx);
    hub.register(&mut engine, &recorder, AppCollector::new(), cx);
    hub.register(&mut engine, &recorder, ProcessCollector::new(), cx);
    hub.register(&mut engine, &recorder, DockerCollector::new(), cx);
    let load_failures = LoadFailureCollector::new(engine.load_failures());
    hub.register(&mut engine, &recorder, load_failures, cx);
    hub.start(engine, wakes, cx);
    TimeMachine::init(recorder, cx);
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
            app_id: Some("whatever-monitor".into()),
            // GPUI drops to 30 fps without focus, but a monitor is mostly watched from other windows.
            inactive_frame_interval: None,
            ..Default::default()
        },
        |window, cx| cx.new(|cx| RootView::new(window, cx)),
    );
    cx.spawn(async move |_| {
        window.await.expect("failed to open the main window");
    })
    .detach();
}
