mod app_menu;
mod appearance;
mod apps;
mod board;
mod chart;
mod control_menu;
mod cpu;
mod disks;
mod docker;
mod docker_menu;
mod failures;
mod gpu;
mod memory;
mod memory_apps;
mod network;
mod page;
mod page_menu;
mod picture_colors;
mod process_menu;
mod process_tree;
mod processes;
mod root;
mod sidebar;
mod system;
mod system_theme;
mod temperature;
mod time_bar;
mod workspace;

pub use root::RootView;

#[cfg(test)]
pub mod testing {
    use std::{cell::RefCell, collections::HashMap};

    use gpui::{App, Modifiers, VisualTestContext};
    use monitor_core::{
        AdapterKind, AdapterTraffic, AppInfo, AppListSnapshot, Battery, Chassis, CollectorFailures,
        ContainerInfo, ContainerState, CoreHistory, CoreUsage, CpuInfo, CpuSensors, CpuSnapshot,
        CpuUsage, Disk, DiskActivity, DiskConnection, DiskInfo, DiskKind, DiskMetric, DiskSnapshot,
        DiskTraffic, Display, DockerSnapshot, DockerStatus, Engine, Failure, FailureCause, Gpu,
        GpuClocks, GpuEngines, GpuInfo, GpuMemory, GpuMetric, GpuReadings, GpuSnapshot, ImageInfo,
        KeeperStatus, LiveApp, LiveContainer, LiveImage, LiveProcess, LoadAverage,
        LoadFailureSnapshot, MemoryDetails, MemorySnapshot, NetworkAdapter, NetworkAdapterInfo,
        NetworkMetric, NetworkRates, NetworkShare, NetworkSnapshot, NetworkTotal, ProcessInfo,
        ProcessListSnapshot, ProcessState, Ssd, SsdHealth, SsdInfo, SsdSnapshot, SystemInfo,
        SystemSnapshot, Temperatures, Timestamp, TrafficChart, TrafficHistorySnapshot,
        TrafficKeeper, TrafficSpan, VideoUsage, Volume, VolumeSpace, VramKind, WakeReceiver,
    };

    use monitor_history::{Limits, Recorder};
    use tempfile::TempDir;

    use crate::{
        config::AppConfig,
        hub::{Hub, testing::Fixed},
        time_machine::TimeMachine,
    };

    thread_local! {
        static RENDERS: RefCell<HashMap<&'static str, usize>> = RefCell::default();
    }

    fn fake_temperatures() -> Temperatures {
        Temperatures {
            samples: [Some(29.), Some(30.)].into(),
            end: 2,
        }
    }

    pub fn count_render(view: &'static str) {
        RENDERS.with_borrow_mut(|renders| *renders.entry(view).or_default() += 1);
    }

    /// Renders per view since the last call.
    pub fn take_renders() -> HashMap<&'static str, usize> {
        RENDERS.take()
    }

    pub fn click(selector: &'static str, cx: &mut VisualTestContext) {
        let bounds = cx.debug_bounds(selector).expect(selector);
        cx.simulate_click(bounds.center(), Modifiers::default());
        cx.run_until_parked();
    }

    /// One that reports everything, and one that reports nothing.
    pub fn fake_gpus() -> GpuSnapshot {
        let info = |name: &str, address: &str| GpuInfo {
            name: name.into(),
            address: address.into(),
            integrated: None,
        };
        let memory = Some(GpuMemory { used: 1, total: 4 });
        GpuSnapshot {
            gpus: vec![
                Gpu {
                    info: info("First", "0000:01:00.0").into(),
                    readings: GpuReadings {
                        usage: Some(40.),
                        engines: Some(GpuEngines {
                            render: 40.,
                            compute: 0.,
                            copy: 0.,
                            video: VideoUsage::Separate {
                                decode: 10.,
                                encode: 0.,
                            },
                        }),
                        vram: memory,
                        vram_kind: Some(VramKind::Gddr6),
                        shared: memory,
                        clocks: GpuClocks::default(),
                        temperature_celsius: Some(30.),
                    },
                    temperatures: fake_temperatures(),
                    history: [
                        (GpuMetric::Usage, [Some(10.), Some(40.)].into()),
                        (GpuMetric::Render, [Some(5.), Some(40.)].into()),
                        (GpuMetric::VideoDecode, [None, Some(10.)].into()),
                    ]
                    .into_iter()
                    .collect(),
                    ..Default::default()
                },
                Gpu {
                    info: info("Second", "0000:02:00.0").into(),
                    ..Default::default()
                },
            ],
            history_end: 2,
        }
    }

    /// A solid-state disk with two volumes, and one of which little is known.
    pub fn fake_disks() -> DiskSnapshot {
        let traffic = DiskTraffic {
            bytes: 1 << 20,
            requests: 8.,
            latency: None,
        };
        let volume = |mount_point: &str| Volume {
            mount_point: mount_point.into(),
            filesystem: "ext4".into(),
            space: Some(VolumeSpace {
                used: 1,
                available: 3,
                total: 4,
            }),
        };
        DiskSnapshot {
            disks: vec![
                Disk {
                    info: DiskInfo {
                        name: "nvme0n1".into(),
                        model: Some("First".into()),
                        size: 1 << 40,
                        kind: Some(DiskKind::Ssd),
                        connection: Some(DiskConnection::Nvme),
                        removable: false,
                    }
                    .into(),
                    activity: Some(DiskActivity {
                        busy: 40.,
                        reads: traffic,
                        writes: traffic,
                        queue: 0.5,
                    }),
                    volumes: vec![
                        volume("/"),
                        volume("/run/media/someone/a disk with quite a long name"),
                    ],
                    history: [(DiskMetric::Busy, [Some(10.), Some(40.)].into())]
                        .into_iter()
                        .collect(),
                },
                Disk {
                    info: DiskInfo {
                        name: "sda".into(),
                        ..Default::default()
                    }
                    .into(),
                    ..Default::default()
                },
            ],
            pressure: None,
            history_end: 2,
        }
    }

    pub fn fake_ssds() -> SsdSnapshot {
        SsdSnapshot {
            ssds: vec![Ssd {
                info: SsdInfo {
                    name: "nvme0n1".into(),
                    ..Default::default()
                }
                .into(),
                temperature_celsius: Some(30.),
                temperatures: fake_temperatures(),
                health: Some(SsdHealth {
                    wear: Some(5.),
                    ..Default::default()
                }),
                ..Default::default()
            }],
        }
    }

    pub fn fake_memory() -> MemorySnapshot {
        MemorySnapshot {
            total: 16 << 30,
            available: 10 << 30,
            cached: 6 << 30,
            details: Some(MemoryDetails {
                free: 4 << 30,
                anonymous: 5 << 30,
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    /// One that reports everything, one that is paused, and one that reports nothing.
    pub fn fake_apps() -> AppListSnapshot {
        let app = |id: &str, name: &str, live| AppInfo {
            id: id.into(),
            name: name.into(),
            processes: 2,
            pids: Some(vec![1, 2]),
            cpu: None,
            memory: None,
            gpu: None,
            network: None,
            live,
        };
        // No real process started then, so no test can end one.
        let live = |paused| {
            Some(LiveApp {
                processes: vec![(1, u64::MAX), (2, u64::MAX)],
                paused,
            })
        };
        AppListSnapshot {
            apps: vec![
                AppInfo {
                    cpu: Some(20.),
                    memory: Some(1 << 30),
                    gpu: Some(5.),
                    network: Some(NetworkRates {
                        received: 1 << 20,
                        sent: 1 << 10,
                    }),
                    ..app("org.example.Busy", "Busy", live(false))
                },
                AppInfo {
                    cpu: Some(0.),
                    memory: Some(1 << 31),
                    gpu: Some(10.),
                    network: Some(NetworkRates::default()),
                    ..app("org.example.Paused", "asleep", live(true))
                },
                AppInfo {
                    pids: None,
                    ..app("unknown", "Unknown", live(false))
                },
            ],
        }
    }

    /// A laptop with a screen and a battery.
    pub fn fake_system() -> SystemSnapshot {
        SystemSnapshot {
            info: SystemInfo {
                host_name: Some("a-computer-with-quite-a-long-name".into()),
                os: Some("Linux".into()),
                kernel: Some("7.3.9-300.fc45.x86_64".into()),
                desktop: Some("GNOME".into()),
                chassis: Some(Chassis::Laptop),
                board: Some("Board".into()),
                ..Default::default()
            }
            .into(),
            uptime: Some(100_000),
            load: Some(LoadAverage {
                one: 1.,
                five: 2.,
                fifteen: 3.,
            }),
            displays: vec![Display::default()],
            batteries: vec![Battery::default()],
        }
    }

    /// Two adapters, of which one is virtual, and a folder whose server does not answer.
    pub fn fake_network() -> NetworkSnapshot {
        let adapter = |name: &str, kind| NetworkAdapter {
            info: NetworkAdapterInfo {
                name: name.into(),
                model: None,
                kind,
            }
            .into(),
            ..Default::default()
        };
        NetworkSnapshot {
            adapters: vec![
                NetworkAdapter {
                    connected: true,
                    link_mbps: Some(1000),
                    addresses: vec!["fd7a:115c:a1e0::201:fedc".parse().unwrap()],
                    rates: Some(NetworkRates {
                        received: 3 << 20,
                        sent: 1 << 20,
                    }),
                    total: Some(NetworkTotal {
                        received: 5 << 30,
                        sent: 1 << 30,
                    }),
                    chart: TrafficChart {
                        lines: [
                            (NetworkMetric::Received, [Some(10.), Some(75.)].into()),
                            (NetworkMetric::Sent, [Some(5.), Some(25.)].into()),
                        ]
                        .into_iter()
                        .collect(),
                        top: 4 << 20,
                    },
                    ..adapter("enp34s0", AdapterKind::Wired)
                },
                adapter("docker0", AdapterKind::Bridge),
            ],
            shares: vec![NetworkShare {
                source: "nas:/media".into(),
                volume: Volume {
                    mount_point: "/mnt/media".into(),
                    filesystem: "NFS".into(),
                    space: None,
                },
            }],
            history_end: 2,
        }
    }

    /// As vnStat gives it a while after it was installed, but it is stopped now.
    pub fn fake_traffic() -> TrafficHistorySnapshot {
        let now = "2026-12-26T17:20[UTC]".parse().unwrap();
        let used = NetworkTotal {
            received: 3 << 30,
            sent: 1 << 30,
        };
        // Not counted before the last two.
        let periods = |span: TrafficSpan| {
            let mut periods = span.periods(&now, |_| Some(used));
            let old = periods.len() - 2;
            periods[..old].iter_mut().for_each(|it| it.traffic = None);
            periods
        };
        TrafficHistorySnapshot {
            keeper: Some(TrafficKeeper {
                name: "vnStat".into(),
                status: KeeperStatus::Stopped,
                updated: Some(Timestamp(1_798_000_000_000)),
                setup: vec!["sudo start it".into()],
            }),
            adapters: vec![AdapterTraffic {
                name: "enp34s0".into(),
                since: Some(Timestamp(1_797_000_000_000)),
                hours: periods(TrafficSpan::Hours),
                days: periods(TrafficSpan::Days),
                months: periods(TrafficSpan::Months),
            }],
        }
    }

    /// One container that has stopped, one that is paused and one that runs, and an image of the last
    /// two and one of none.
    pub fn fake_docker() -> DockerSnapshot {
        // Docker has none with such IDs, so no test can stop one.
        let container = |name: &str, state, status: &str, cpu, memory| ContainerInfo {
            id: name.into(),
            name: name.into(),
            image: "test/used:1".into(),
            image_id: "used".into(),
            state,
            status: status.into(),
            cpu,
            memory,
            live: Some(LiveContainer {
                id: format!("test-{name}").into(),
            }),
        };
        let image = |id: &str, tags: &[&str], size| ImageInfo {
            id: id.into(),
            tags: tags.iter().map(|tag| (*tag).into()).collect(),
            size,
            live: Some(LiveImage {
                reference: format!("test/{id}").into(),
            }),
        };
        let stopped = ContainerInfo {
            image: "gone".into(),
            image_id: "gone".into(),
            ..container("old", ContainerState::Exited, "Exited (0)", None, None)
        };
        let paused = (Some(0.), Some(1 << 30));
        let running = (Some(20.), Some(1 << 20));
        DockerSnapshot {
            status: DockerStatus::Running,
            containers: Some(vec![
                stopped,
                container(
                    "asleep",
                    ContainerState::Paused,
                    "Up (Paused)",
                    paused.0,
                    paused.1,
                ),
                container("Busy", ContainerState::Running, "Up", running.0, running.1),
            ]),
            images: Some(vec![
                image("unused", &[], 1 << 30),
                image("used", &["test/used:1"], 1 << 20),
            ]),
        }
    }

    /// One collector that loaded everything, and one that did not.
    fn fake_failures() -> LoadFailureSnapshot {
        let collector = |name: &'static str, failures| CollectorFailures {
            collector: name.into(),
            failures,
        };
        let failure = Failure {
            what: "Speed of the module in slot 1".into(),
            source: "/run/udev/data/+dmi:id: MEMORY_DEVICE_0_CONFIGURED_SPEED_MTS".into(),
            cause: FailureCause::Missing,
        };
        LoadFailureSnapshot {
            collectors: vec![
                collector("cpu", Vec::new()),
                collector("memory", vec![failure]),
            ],
        }
    }

    /// Sets up everything the views need, with one fixed snapshot per topic. Recording is off. Keep
    /// the engine and the folder of the recordings until the test ends.
    pub fn fake_app(cx: &mut App) -> (Hub, (Engine, TempDir), WakeReceiver) {
        monitor_design::init(cx);
        AppConfig::init(AppConfig::default(), cx);
        AppConfig::update(cx, |config| {
            config.history.record = false;
            // It would subscribe to more than the page being tested. It has tests of its own.
            config.expanded_sidebar = false;
        });
        let dir = tempfile::tempdir().unwrap();
        let recorder = Recorder::open(dir.path().into(), Limits::default());
        let cpu = CpuSnapshot {
            info: CpuInfo::default().into(),
            sensors: CpuSensors {
                temperature_celsius: Some(30.),
                ..Default::default()
            },
            usage: Some(CpuUsage {
                total: 40.,
                cores: (0..8)
                    .map(|id| CoreUsage {
                        id,
                        usage: Some(40.),
                        asleep: Some(20),
                    })
                    .collect(),
            }),
            history: [Some(10.), Some(40.)].into(),
            core_history: (0..8)
                .map(|id| CoreHistory {
                    id,
                    samples: [Some(10.), Some(40.)].into(),
                })
                .collect(),
            history_end: 2,
            temperatures: fake_temperatures(),
        };
        let processes = (1..=5000)
            .map(|pid| ProcessInfo {
                pid,
                name: "test".into(),
                // Each started the next.
                parent: Some(pid - 1),
                cpu: None,
                rss_bytes: 0,
                own_bytes: Some(1 << 20),
                state: ProcessState::Sleeping,
                // No real process started then, so no test can end one.
                live: Some(LiveProcess {
                    start_time: u64::MAX,
                }),
            })
            .collect();

        let (mut engine, wakes) = Engine::new();
        let mut hub = Hub::default();
        hub.register(&mut engine, &recorder, Fixed(cpu), cx);
        hub.register(&mut engine, &recorder, Fixed(fake_apps()), cx);
        hub.register(&mut engine, &recorder, Fixed(fake_memory()), cx);
        hub.register(&mut engine, &recorder, Fixed(fake_gpus()), cx);
        hub.register(&mut engine, &recorder, Fixed(fake_disks()), cx);
        hub.register(&mut engine, &recorder, Fixed(fake_ssds()), cx);
        hub.register(
            &mut engine,
            &recorder,
            Fixed(ProcessListSnapshot { processes }),
            cx,
        );
        hub.register(&mut engine, &recorder, Fixed(fake_system()), cx);
        hub.register(&mut engine, &recorder, Fixed(fake_network()), cx);
        hub.register(&mut engine, &recorder, Fixed(fake_traffic()), cx);
        hub.register(&mut engine, &recorder, Fixed(fake_docker()), cx);
        hub.register(&mut engine, &recorder, Fixed(fake_failures()), cx);
        cx.set_global(hub.clone());
        TimeMachine::init(recorder, cx);
        (hub, (engine, dir), wakes)
    }
}
