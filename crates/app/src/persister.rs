//! Keeps the [`AppConfig`] on disk: the theme, the layout, what each page shows, everything.
//!
//! It is saved in `~/.config/whatever-monitor/config.toml`, or in `$XDG_CONFIG_HOME` if that is set.
//!
//! - **Saving** needs nothing from a view. The [`Persister`] observes the config and saves it a
//!   moment after any change, on a thread of its own, and also when the app quits.
//! - **Loading** happens once, before there is a window. Each saved setting replaces its default.
//!   One that is missing or no longer makes sense keeps the default and does not affect the others,
//!   so a setting can be added without breaking the files that exist.
//!
//! What this asks of the config:
//! - Every setting must be `Serialize` and `Deserialize`, or it does not compile. Never use
//!   `#[serde(skip)]`.
//! - The names of fields and variants are the file format. To rename one, keep the old name with
//!   `#[serde(alias = "...")]`, or users lose that setting.
//! - An `Option` must be `None` by default: TOML has no way to say that it was turned off.

use std::{
    fs::{self, File},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::mpsc::{Receiver, Sender, channel},
    thread::{self, JoinHandle},
    time::Duration,
};

use directories::ProjectDirs;
use gpui::{App, Context, Entity, Global, prelude::*};
use toml::{Table, Value};

use crate::config::AppConfig;

/// How long the config must stay the same before it is saved. Dragging in the color picker changes
/// it on every frame.
const DELAY: Duration = Duration::from_millis(500);

/// Where the config is saved, or `None` if the user has no home directory.
pub fn config_path() -> Option<PathBuf> {
    let dirs = ProjectDirs::from("", "", "whatever-monitor")?;
    Some(dirs.config_dir().join("config.toml"))
}

/// The config saved at `path`, with the default for everything that is not there. Reads from disk,
/// so call it before there is a window.
pub fn load(path: &Path) -> AppConfig {
    let error = match fs::read_to_string(path) {
        Ok(text) => match text.parse() {
            Ok(saved) => return restore(saved),
            Err(error) => error.to_string(),
        },
        Err(error) if error.kind() == io::ErrorKind::NotFound => return AppConfig::default(),
        Err(error) => error.to_string(),
    };
    // The next change saves over it, and it may be a file edited by hand with one typo.
    let aside = path.with_extension("toml.broken");
    log::warn!(
        "could not read the config, so it is moved to {}: {error}",
        aside.display()
    );
    if let Err(error) = fs::rename(path, &aside) {
        log::warn!("could not move the config: {error}");
    }
    AppConfig::default()
}

fn restore(saved: Table) -> AppConfig {
    let defaults = Table::try_from(AppConfig::default()).expect("the config is plain data");
    let accepts = |table: &Table| table.clone().try_into::<AppConfig>().map(drop);
    merge(defaults, saved, &accepts)
        .try_into()
        .expect("only accepted settings are merged")
}

/// Replaces the values in `table` with the `saved` ones, one by one, except those that would make
/// `accepts` fail.
fn merge(
    mut table: Table,
    saved: Table,
    accepts: &dyn Fn(&Table) -> Result<(), toml::de::Error>,
) -> Table {
    for (key, value) in saved {
        let previous = table.get(&key).cloned();
        let value = match (&previous, value) {
            (Some(Value::Table(inner)), Value::Table(saved)) => {
                let accepts_inner = |inner: &Table| {
                    let mut table = table.clone();
                    table.insert(key.clone(), inner.clone().into());
                    accepts(&table)
                };
                merge(inner.clone(), saved, &accepts_inner).into()
            }
            (_, value) => value,
        };
        table.insert(key.clone(), value);
        if let Err(error) = accepts(&table) {
            log::warn!("ignoring the saved setting `{key}`: {error}");
            match previous {
                Some(previous) => table.insert(key, previous),
                None => table.remove(&key),
            };
        }
    }
    table
}

/// Replaces the file at once, so that a crash leaves either the old config or the new one.
fn save(path: &Path, config: &AppConfig) -> io::Result<()> {
    let text = toml::to_string(config).map_err(io::Error::other)?;
    // Renaming would replace a link, which people use to keep their config files elsewhere.
    let path = fs::canonicalize(path).unwrap_or_else(|_| path.to_owned());
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let new = path.with_extension("toml.new");
    let mut file = File::create(&new)?;
    file.write_all(text.as_bytes())?;
    file.sync_all()?;
    fs::rename(new, path)
}

/// Saves the config whenever it changes.
pub struct Persister {
    /// What is saved, or about to be.
    saved: AppConfig,
    /// `None` once the app is quitting.
    writer: Option<Writer>,
}

struct Writer {
    changes: Sender<AppConfig>,
    thread: JoinHandle<()>,
}

struct GlobalPersister(#[expect(dead_code, reason = "keeps it alive")] Entity<Persister>);

impl Global for GlobalPersister {}

impl Persister {
    /// Saves every change of the [`AppConfig`] to `path` from now on. Needs the config.
    pub fn init(path: PathBuf, cx: &mut App) {
        let (changes, received) = channel();
        let thread = thread::Builder::new()
            .name("persister".to_owned())
            .spawn(move || write_changes(&path, &received))
            .expect("failed to spawn the persister thread");
        let persister = cx.new(|cx| {
            cx.observe_global::<AppConfig>(Self::follow_config).detach();
            cx.on_app_quit(Self::finish).detach();
            Self {
                saved: cx.global::<AppConfig>().clone(),
                writer: Some(Writer { changes, thread }),
            }
        });
        cx.set_global(GlobalPersister(persister));
    }

    fn follow_config(&mut self, cx: &mut Context<Self>) {
        let config = cx.global::<AppConfig>();
        if self.saved == *config {
            return;
        }
        self.saved = config.clone();
        if let Some(writer) = &self.writer {
            // Fails only if the thread panicked, which was reported then.
            let _ = writer.changes.send(config.clone());
        }
    }

    /// Saves what is still waiting. It blocks, since the process ends right after this.
    fn finish(&mut self, _: &mut Context<Self>) -> impl Future<Output = ()> + use<> {
        if let Some(Writer { changes, thread }) = self.writer.take() {
            drop(changes);
            // Fails only if the thread panicked, which was reported then.
            let _ = thread.join();
        }
        async {}
    }
}

/// Runs until the sender is gone, and leaves nothing unsaved.
fn write_changes(path: &Path, changes: &Receiver<AppConfig>) {
    while let Ok(mut config) = changes.recv() {
        while let Ok(newer) = changes.recv_timeout(DELAY) {
            config = newer;
        }
        if let Err(error) = save(path, &config) {
            log::warn!("could not save the config: {error}");
        }
    }
}

#[cfg(test)]
mod tests {
    use gpui::{TestAppContext, rgb};
    use monitor_core::{
        ChartSpan, DiskMetric, GpuMetric, MemoryMetric, NetworkMetric, TrafficSpan,
    };
    use monitor_design::{Appearance, ChartStyle, ColorEngine, SchemeVariant, Typeface};

    use super::*;
    use crate::{
        board::{Board, Reading},
        config::{
            AppColumn, AppsConfig, ChartConfig, ContainerColumn, CpuChartMode, CpuConfig, CpuTab,
            DisksConfig, DockerConfig, FailuresConfig, GpuConfig, GpuTab, HistoryConfig,
            ImageColumn, LOCAL_SERVER_ID, MemoryAppColumn, MemoryAppsConfig, MemoryConfig,
            MemoryTab, NetworkConfig, Order, ProcessColumn, ProcessOrder, ProcessesConfig,
            RemoteServer, Sensor, ServersConfig, SourcesConfig, SourcesTab, SystemConfig,
            SystemTab, TimeSpan,
        },
        desktop_theme,
        layout::{Layout, Page},
        views::{
            RootView,
            testing::{click, fake_app},
        },
    };

    /// Differs from the default in every setting. Spelled out, without `..`, so that a new setting
    /// does not compile until it is here too. The next test finds those of the appearance, which has
    /// a private field.
    fn everything_changed() -> AppConfig {
        let mut appearance = Appearance::default();
        appearance.engine = ColorEngine::Dynamic(SchemeVariant::FruitSalad);
        appearance.dark = false;
        appearance.follow_system = true;
        appearance.contrast = -30;
        appearance.typeface = Typeface::Roboto;
        appearance.reduced_motion = true;
        appearance.desktop_theme = Some(desktop_theme::testing::palette("#1a1b26"));
        appearance.set_seed(rgb(0x0102fe).into());
        let mut layout = Layout::default();
        layout.show_alone(Page::Processes);
        layout.show_beside(Page::Processes, Page::Memory);
        layout.set_split(0.3);
        let mut board = Board::default();
        board.grid = false;
        board.dots = true;
        board.set_columns(3);
        board.resize(0, 2, 3);
        board.set_style(0, ChartStyle::Bars);
        board.toggle(0, "vps-1", Reading::CpuTemperature);
        let from_source = Reading::Source {
            source: "api".into(),
            metric: "http_requests_total".into(),
            labels: vec![("status_class".into(), "2xx".into())],
            rate: true,
        };
        board.toggle(1, LOCAL_SERVER_ID, from_source);
        let chart = ChartConfig {
            shown: false,
            grid: false,
            dots: false,
            style: ChartStyle::Steps,
        };
        AppConfig {
            appearance,
            smooth_slides: false,
            chart_span: ChartSpan::SixHours,
            show_fps: true,
            expanded_sidebar: false,
            servers: ServersConfig {
                selected: "vps-1".into(),
                keep_connected: false,
                remote: vec![RemoteServer {
                    id: "vps-1".into(),
                    name: "Production".into(),
                    address: "ops@example.com".into(),
                }],
                collapsed: ["vps-1".into()].into(),
            },
            history: HistoryConfig {
                record: false,
                time_bar: false,
                span: TimeSpan::Day,
                activity: false,
            },
            layout,
            board,
            system: SystemConfig {
                tab: SystemTab::Motherboard,
                overview: false,
                usage: false,
                hardware: false,
                storage: false,
                network: false,
                virtual_adapters: true,
            },
            cpu: CpuConfig {
                tab: CpuTab::Hardware,
                chart,
                mode: CpuChartMode::PerCore,
                core_style: ChartStyle::Dense,
                temperature: false,
                temperature_style: ChartStyle::Bars,
                beside: Some(Sensor::Power),
                power: false,
                power_style: ChartStyle::Steps,
                core_bars: false,
                sleep: false,
            },
            memory: MemoryConfig {
                tab: MemoryTab::Hardware,
                chart,
                metrics: vec![MemoryMetric::Swap, MemoryMetric::Waiting]
                    .try_into()
                    .unwrap(),
                power: false,
                power_style: ChartStyle::Line,
                advanced: true,
                apps: MemoryAppsConfig {
                    small: true,
                    background: true,
                    unfolded: ["org.example.App".to_owned()].into(),
                    order: Order {
                        by: MemoryAppColumn::Name,
                        descending: false,
                    },
                },
            },
            gpu: GpuConfig {
                tab: GpuTab::Hardware,
                selected: 1,
                chart,
                metrics: vec![GpuMetric::Copy, GpuMetric::VideoDecode]
                    .try_into()
                    .unwrap(),
                temperature: false,
                temperature_style: ChartStyle::Dense,
                beside: Some(Sensor::Power),
                power: false,
                power_style: ChartStyle::Bars,
                engines: false,
                details: false,
            },
            disks: DisksConfig {
                selected: Some("sda".into()),
                chart,
                metrics: vec![DiskMetric::Space, DiskMetric::Waiting]
                    .try_into()
                    .unwrap(),
                temperature: false,
                temperature_style: ChartStyle::Line,
                volumes: false,
                details: false,
                health: false,
            },
            network: NetworkConfig {
                selected: Some("enp34s0".into()),
                chart,
                metrics: vec![NetworkMetric::Sent].try_into().unwrap(),
                history: false,
                span: TrafficSpan::Months,
                history_style: ChartStyle::Stacked,
                details: false,
                virtual_adapters: true,
            },
            apps: AppsConfig {
                gpu: false,
                network: false,
                controls: false,
                unfolded: ["org.example.App".to_owned()].into(),
                order: Order {
                    by: AppColumn::Sent,
                    descending: false,
                },
            },
            processes: ProcessesConfig {
                pid: false,
                state: false,
                tree: true,
                search: false,
                controls: false,
                order: ProcessOrder {
                    by: ProcessColumn::Name,
                    descending: false,
                },
            },
            docker: DockerConfig {
                stopped: false,
                images: false,
                controls: false,
                container_order: Order {
                    by: ContainerColumn::Name,
                    descending: false,
                },
                image_order: Order {
                    by: ImageColumn::Size,
                    descending: true,
                },
            },
            sources: SourcesConfig {
                tab: SourcesTab::Raw,
                selected: Some("postgres".into()),
                chart,
                status_style: ChartStyle::Dense,
                sparklines: false,
            },
            failures: FailuresConfig { sources: false },
        }
    }

    #[test]
    fn everything_changed_leaves_nothing_out() {
        fn assert_differs(path: &str, default: &Value, changed: &Value) {
            if let (Value::Table(default), Value::Table(changed)) = (default, changed) {
                for (key, default) in default {
                    assert_differs(&format!("{path}.{key}"), default, &changed[key]);
                }
            } else {
                assert_ne!(default, changed, "{path} is still the default");
            }
        }
        let saved = |config| Value::Table(Table::try_from(config).unwrap());
        let (default, changed) = (saved(AppConfig::default()), saved(everything_changed()));
        assert_differs("config", &default, &changed);
    }

    fn restored(text: &str) -> AppConfig {
        restore(text.parse().unwrap())
    }

    #[test]
    fn every_setting_survives_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("not/there/yet/config.toml");
        assert_eq!(load(&path), AppConfig::default(), "nothing is saved yet");
        for config in [everything_changed(), AppConfig::default()] {
            save(&path, &config).unwrap();
            assert_eq!(load(&path), config);
        }
    }

    #[test]
    fn every_engine_survives_a_restart() {
        for engine in ColorEngine::all() {
            let mut config = AppConfig::default();
            config.appearance.engine = engine;
            assert_eq!(restored(&toml::to_string(&config).unwrap()), config);
        }
    }

    #[test]
    fn a_font_that_was_replaced_is_still_understood() {
        // On its own, since in a whole config a value that is not understood gets the default.
        let typeface = |name: &str| Value::from(name).try_into::<Typeface>();
        assert_eq!(typeface("inter"), Ok(Typeface::GoogleSansFlex));
        assert_eq!(typeface("google-sans-flex"), Ok(Typeface::GoogleSansFlex));
        assert!(typeface("comic-sans").is_err());
    }

    #[test]
    fn a_theme_saved_when_only_omarchy_had_one_is_kept() {
        let mut expected = AppConfig::default();
        expected.appearance.desktop_theme = Some(desktop_theme::testing::palette("#1a1b26"));
        let saved = toml::to_string(&expected).unwrap();
        let older = saved.replace("appearance.desktop_theme", "appearance.omarchy");
        assert_ne!(older, saved);
        assert_eq!(restored(&older), expected);
    }

    #[test]
    fn a_bad_setting_does_not_affect_the_others() {
        let mut expected = AppConfig {
            show_fps: true,
            ..AppConfig::default()
        };
        expected.cpu.core_bars = false;
        expected.appearance.dark = false;
        let config = restored(
            r##"
            show_fps = true
            smooth_slides = "very"
            from_the_future = 1
            memory = 3
            [gpu]
            metrics = []
            [cpu]
            mode = "sideways"
            core_bars = false
            [appearance]
            seed = "#12"
            engine = "crayons"
            dark = false
            "##,
        );
        assert_eq!(config, expected);
    }

    #[test]
    fn a_layout_edited_by_hand_stays_possible() {
        let layout =
            restored("layout = { first = 'memory', second = 'memory', split = 7.0 }").layout;
        assert_eq!(layout.pages().collect::<Vec<_>>(), [Page::Memory]);
        assert_eq!(layout.split(), 1.);
        let layout = restored("layout.split = nan").layout;
        assert_eq!(layout, Layout::default());
    }

    #[test]
    fn an_unknown_selected_server_falls_back_to_local() {
        let servers = restored(
            r#"
            [servers]
            selected = "missing"
            [[servers.remote]]
            id = "local"
            name = ""
            address = "ops@example.com"
            "#,
        )
        .servers;
        assert_eq!(servers.selected, LOCAL_SERVER_ID);
        assert!(servers.keep_connected, "saved before this setting existed");
        assert_eq!(servers.remote.len(), 1);
        assert_ne!(servers.remote[0].id, LOCAL_SERVER_ID);
        assert_eq!(servers.remote[0].name, "ops@example.com");
    }

    #[test]
    fn an_unreadable_file_is_kept_aside() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        fs::write(&path, "show_fps = tru").unwrap();
        assert_eq!(load(&path), AppConfig::default());
        let aside = fs::read_to_string(dir.path().join("config.toml.broken"));
        assert_eq!(aside.unwrap(), "show_fps = tru");
    }

    #[test]
    fn a_link_to_the_config_stays_a_link() {
        let dir = tempfile::tempdir().unwrap();
        let (target, link) = (dir.path().join("dotfile"), dir.path().join("config.toml"));
        fs::write(&target, "").unwrap();
        std::os::unix::fs::symlink(&target, &link).unwrap();
        save(&link, &everything_changed()).unwrap();
        assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
        assert_eq!(load(&target), everything_changed());
    }

    #[gpui::test]
    fn what_is_toggled_in_a_view_is_saved_when_quitting(cx: &mut TestAppContext) {
        let _app = cx.update(fake_app);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        cx.update(|cx| Persister::init(path.clone(), cx));
        let (_root, cx) = cx.add_window_view(RootView::new);
        cx.run_until_parked();

        click("toggle-Core bars", cx);
        click("toggle-Dots", cx);
        let config = cx.update(|_, cx| {
            AppConfig::update(cx, |app| app.appearance.dark = false);
            cx.global::<AppConfig>().clone()
        });
        cx.run_until_parked();
        cx.cx.update(|cx| cx.shutdown());

        let saved = load(&path);
        assert!(!saved.cpu.core_bars && !saved.cpu.chart.dots && !saved.appearance.dark);
        assert_eq!(saved, config);
    }
}
