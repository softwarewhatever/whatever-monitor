use std::{
    collections::HashMap,
    io::{Read, Write},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    thread,
};

use monitor_core::{ControlFailure, FailureCause, SubscriptionGuard};
use monitor_linux::Controller;
use monitor_protocol::{
    AgentMessage, CHARTS_FEATURE, ClientMessage, PROTOCOL_VERSION, ProtocolError,
    read_client_message, read_magic, write_agent_message, write_magic,
};

use crate::core::AgentCore;

static NEXT_CLIENT_ID: AtomicU64 = AtomicU64::new(1);

/// What a client may do besides looking.
#[derive(Debug, Clone)]
pub enum Access {
    ReadOnly,
    /// It is the app itself, on this machine: it decides whether to record, and acts on the machine.
    Owner(Controller),
}

/// Serves a connected client over a bidirectional stream (either stdio or a Unix socket).
pub fn serve_stream<R, W>(
    core: Arc<AgentCore>,
    access: Access,
    mut input: R,
    mut output: W,
) -> Result<(), ProtocolError>
where
    R: Read + Send + 'static,
    W: Write,
{
    read_magic(&mut input)?;
    let Some(ClientMessage::Hello { version }) = read_client_message(&mut input)? else {
        return Err(ProtocolError::UnexpectedMessage);
    };

    write_magic(&mut output)?;
    let mut tracks = core.tracks();
    tracks.push(CHARTS_FEATURE.to_owned());
    write_agent_message(
        &mut output,
        &AgentMessage::Welcome {
            version: PROTOCOL_VERSION,
            tracks,
            read_only: matches!(access, Access::ReadOnly),
            history_start: core.history_start(),
            can_configure_sources: core.can_configure_sources(),
        },
    )?;

    if version != PROTOCOL_VERSION {
        log::info!("client speaks protocol v{version}, agent speaks v{PROTOCOL_VERSION}");
        return Ok(());
    }

    let client_id = NEXT_CLIENT_ID.fetch_add(1, Ordering::Relaxed);
    let (tx, rx) = async_channel::bounded::<AgentMessage>(256);

    let reader = thread::Builder::new()
        .name(format!("agent-reader-{client_id}"))
        .spawn(move || {
            let mut guards: HashMap<String, SubscriptionGuard> = HashMap::new();
            let is_owner = matches!(access, Access::Owner(_));
            while let Ok(Some(message)) = read_client_message(&mut input) {
                match message {
                    ClientMessage::Subscribe { track } => {
                        if !guards.contains_key(&track)
                            && let Some(guard) =
                                core.subscribe_client(client_id, &track, tx.clone(), is_owner)
                        {
                            guards.insert(track, guard);
                        }
                    }
                    ClientMessage::Unsubscribe { track } => {
                        guards.remove(&track);
                        core.unsubscribe_client(client_id, &track);
                    }
                    ClientMessage::Survey {
                        request_id,
                        from,
                        to,
                        levels_every_ms,
                    } => {
                        let survey = core.survey(from, to, levels_every_ms);
                        let _ = tx.send_blocking(AgentMessage::SurveyResponse {
                            request_id,
                            history_start: survey.history_start,
                            made: survey.made,
                            recorded: survey.recorded,
                            levels: survey.levels,
                        });
                    }
                    ClientMessage::RestoreMoment { request_id, moment } => {
                        let records = core.restore_moment(moment);
                        let _ = tx.send_blocking(AgentMessage::MomentResponse {
                            request_id,
                            records,
                        });
                    }
                    ClientMessage::Charts {
                        request_id,
                        tracks,
                        to,
                        slot_ms,
                    } => {
                        let charts = core.charts(&tracks, to, slot_ms);
                        let _ =
                            tx.send_blocking(AgentMessage::ChartsResponse { request_id, charts });
                    }
                    ClientMessage::ListSources { request_id } => {
                        let list = core.list_sources();
                        let _ = tx
                            .send_blocking(AgentMessage::SourcesListResponse { request_id, list });
                    }
                    ClientMessage::UpsertSource {
                        request_id,
                        expected_hash,
                        source,
                    } => {
                        let result = core.upsert_source(expected_hash.as_deref(), source);
                        let _ = tx.send_blocking(AgentMessage::UpsertSourceResponse {
                            request_id,
                            result,
                        });
                    }
                    ClientMessage::DeleteSource { request_id, target } => {
                        let result = core.delete_source(&target);
                        let _ = tx.send_blocking(AgentMessage::DeleteSourceResponse {
                            request_id,
                            result,
                        });
                    }
                    ClientMessage::TestSource { request_id, source } => {
                        let result = core.test_source(&source);
                        let _ = tx
                            .send_blocking(AgentMessage::TestSourceResponse { request_id, result });
                    }
                    ClientMessage::SetRecording { on } => {
                        if is_owner {
                            core.set_recording(on);
                        }
                    }
                    ClientMessage::Control {
                        request_id,
                        control,
                    } => {
                        let (access, tx) = (access.clone(), tx.clone());
                        let work = move || {
                            let result = match access {
                                Access::Owner(controller) => controller.control(&control),
                                Access::ReadOnly => {
                                    Err(ControlFailure::of_one(FailureCause::Denied))
                                }
                            };
                            // Fails only if the client left meanwhile.
                            let _ = tx.send_blocking(AgentMessage::ControlResponse {
                                request_id,
                                result,
                            });
                        };
                        // Stopping a container can take minutes, which nothing else waits for.
                        let thread = thread::Builder::new().name("agent-control".to_owned());
                        if let Err(error) = thread.spawn(work) {
                            log::warn!("could not start a thread: {error}");
                        }
                    }
                    ClientMessage::Hello { .. } => break,
                }
            }
            core.disconnect_client(client_id);
            drop(guards);
            tx.close();
        })
        .map_err(ProtocolError::Io)?;

    while let Ok(message) = rx.recv_blocking() {
        if let Err(error) = write_agent_message(&mut output, &message) {
            log::debug!("stopping agent writer {client_id}: {error}");
            break;
        }
    }

    let _ = reader.join();
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::{io, time::Duration};

    use monitor_core::{
        Collector, Control, CpuInfo, CpuSnapshot, CpuUsage, Failure, LoadFailure, ProcessAction,
        Reach, Timestamp,
    };
    use monitor_protocol::{decode_snapshot, read_agent_message, write_client_message};

    use super::*;

    struct FakeCpu(u32);

    impl LoadFailure for FakeCpu {
        fn load_failures(&self) -> Vec<Failure> {
            Vec::new()
        }
    }

    impl Collector for FakeCpu {
        type Output = CpuSnapshot;

        fn interval(&self) -> Duration {
            Duration::from_millis(10)
        }

        fn collect(&mut self) -> CpuSnapshot {
            self.0 += 1;
            CpuSnapshot {
                info: CpuInfo {
                    model: Some("VPS CPU".into()),
                    cores: 2,
                    threads: 2,
                    ..Default::default()
                }
                .into(),
                usage: Some(CpuUsage {
                    total: (self.0 % 100) as f32,
                    cores: Vec::new(),
                }),
                sensors: monitor_core::CpuSensors::default(),
                history: [].into(),
                core_history: Vec::new(),
                history_end: 0,
                temperatures: monitor_core::SensorSamples::default(),
                power: monitor_core::SensorSamples::default(),
            }
        }
    }

    #[test]
    fn a_slow_client_stays_subscribed() {
        let dir = tempfile::tempdir().unwrap();
        let sources = monitor_sources::SourceStore::open(dir.path().into(), false, false);
        let core = AgentCore::with_collector(FakeCpu(0), None, sources);
        let (tx, rx) = async_channel::bounded(1);
        let _guard = core.subscribe_client(1, "cpu", tx, false).unwrap();
        // It is full for many snapshots.
        thread::sleep(Duration::from_millis(100));
        let missed = rx.recv_blocking().unwrap();
        assert!(matches!(missed, AgentMessage::Snapshot { .. }));
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let mut received = 0;
        while received < 3 && std::time::Instant::now() < deadline {
            match rx.try_recv() {
                Ok(_) => received += 1,
                Err(_) => thread::sleep(Duration::from_millis(5)),
            }
        }
        assert_eq!(received, 3);
    }

    #[test]
    fn the_app_on_this_machine_records_and_controls() {
        let dir = tempfile::tempdir().unwrap();
        let sources = monitor_sources::SourceStore::open(dir.path().join("s"), false, false);
        let core = AgentCore::with_collector(FakeCpu(0), Some(dir.path().join("history")), sources);
        let (agent_in, mut client_out) = io::pipe().unwrap();
        let (mut client_in, agent_out) = io::pipe().unwrap();
        let access = Access::Owner(Controller::default());
        let served = core.clone();
        let server = thread::spawn(move || serve_stream(served, access, agent_in, agent_out));
        write_magic(&mut client_out).unwrap();
        let mut send = |message| write_client_message(&mut client_out, &message).unwrap();

        let version = PROTOCOL_VERSION;
        thread::sleep(Duration::from_millis(50));
        assert_eq!(core.history_start(), None, "it was not told to record yet");
        let mut child = std::process::Command::new("sleep")
            .arg("60")
            .spawn()
            .unwrap();
        let stat = std::fs::read_to_string(format!("/proc/{}/stat", child.id())).unwrap();
        let (_, fields) = stat.rsplit_once(") ").unwrap();
        let start_time = fields.split(' ').nth(19).unwrap().parse().unwrap();
        send(ClientMessage::Hello { version });
        send(ClientMessage::SetRecording { on: true });
        send(ClientMessage::Control {
            request_id: 1,
            control: Control::Process {
                pid: child.id(),
                start_time,
                reach: Reach::Process,
                action: ProcessAction::Kill,
            },
        });
        read_magic(&mut client_in).unwrap();
        let welcome = read_agent_message(&mut client_in).unwrap();
        let is_owner = matches!(
            welcome,
            Some(AgentMessage::Welcome {
                read_only: false,
                ..
            })
        );
        assert!(is_owner, "{welcome:?}");
        let answer = read_agent_message(&mut client_in).unwrap();
        let expected = AgentMessage::ControlResponse {
            request_id: 1,
            result: Ok(()),
        };
        assert_eq!(answer, Some(expected));
        assert!(!child.wait().unwrap().success());

        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while core.history_start().is_none() {
            assert!(std::time::Instant::now() < deadline, "nothing was recorded");
            thread::sleep(Duration::from_millis(5));
        }
        drop(client_out);
        server.join().unwrap().unwrap();
    }

    #[test]
    fn handshake_subscribe_snapshot_history_and_clean_eof() {
        let dir = tempfile::tempdir().unwrap();
        let sources_dir = dir.path().join("sources.d");
        let sources = monitor_sources::SourceStore::open(sources_dir.clone(), false, false);
        let core = AgentCore::with_collector(FakeCpu(0), Some(dir.path().join("history")), sources);
        core.set_recording(true);
        let (agent_in, mut client_out) = io::pipe().unwrap();
        let (mut client_in, agent_out) = io::pipe().unwrap();

        let server =
            thread::spawn(move || serve_stream(core, Access::ReadOnly, agent_in, agent_out));

        write_magic(&mut client_out).unwrap();
        write_client_message(
            &mut client_out,
            &ClientMessage::Hello {
                version: PROTOCOL_VERSION,
            },
        )
        .unwrap();

        read_magic(&mut client_in).unwrap();
        match read_agent_message(&mut client_in).unwrap() {
            Some(AgentMessage::Welcome {
                version,
                tracks,
                read_only,
                can_configure_sources,
                ..
            }) => {
                assert_eq!(version, PROTOCOL_VERSION);
                assert_eq!(tracks, ["cpu", "external_sources", CHARTS_FEATURE]);
                assert!(read_only);
                assert!(can_configure_sources);
            }
            other => panic!("expected welcome, got {other:?}"),
        }

        write_client_message(
            &mut client_out,
            &ClientMessage::Subscribe {
                track: "cpu".into(),
            },
        )
        .unwrap();

        let Some(AgentMessage::Snapshot {
            track,
            version,
            payload,
            ..
        }) = read_agent_message(&mut client_in).unwrap()
        else {
            panic!("expected snapshot");
        };
        assert_eq!(track, "cpu");
        let snapshot: CpuSnapshot = decode_snapshot(version, &payload).unwrap();
        assert_eq!(snapshot.info.model.as_deref(), Some("VPS CPU"));

        write_client_message(
            &mut client_out,
            &ClientMessage::Survey {
                request_id: 1,
                from: Timestamp(0),
                to: Timestamp::now(),
                levels_every_ms: Some(1000),
            },
        )
        .unwrap();
        match read_agent_message(&mut client_in).unwrap() {
            Some(AgentMessage::SurveyResponse { request_id, .. }) => assert_eq!(request_id, 1),
            other => panic!("expected survey response, got {other:?}"),
        }

        write_client_message(
            &mut client_out,
            &ClientMessage::RestoreMoment {
                request_id: 2,
                moment: Timestamp::now(),
            },
        )
        .unwrap();
        match read_agent_message(&mut client_in).unwrap() {
            Some(AgentMessage::MomentResponse { request_id, .. }) => assert_eq!(request_id, 2),
            other => panic!("expected moment response, got {other:?}"),
        }

        write_client_message(
            &mut client_out,
            &ClientMessage::Charts {
                request_id: 3,
                // An app may know more than its agent does.
                tracks: vec!["cpu".into(), "from_the_future".into()],
                to: Timestamp::now(),
                slot_ms: 60_000,
            },
        )
        .unwrap();
        match read_agent_message(&mut client_in).unwrap() {
            Some(AgentMessage::ChartsResponse { request_id, charts }) => {
                assert_eq!(request_id, 3);
                assert!(charts.iter().all(|(track, _)| track == "cpu"));
            }
            other => panic!("expected charts, got {other:?}"),
        }

        // Only the app on the same machine may do anything to it.
        let control = Control::Process {
            pid: std::process::id(),
            start_time: 0,
            reach: Reach::Process,
            action: ProcessAction::Kill,
        };
        write_client_message(
            &mut client_out,
            &ClientMessage::Control {
                request_id: 20,
                control,
            },
        )
        .unwrap();
        match read_agent_message(&mut client_in).unwrap() {
            Some(AgentMessage::ControlResponse { request_id, result }) => {
                assert_eq!(request_id, 20);
                assert_eq!(result.unwrap_err().cause, FailureCause::Denied);
            }
            other => panic!("expected control response, got {other:?}"),
        }

        // Start a stub local Prometheus exporter and exercise TestSource -> UpsertSource -> DeleteSource.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut stream = stream;
                let mut buf = [0u8; 512];
                let _ = stream.read(&mut buf);
                let body = "# TYPE demo_up gauge\ndemo_up 1\n";
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.flush();
            }
        });
        let spec = monitor_core::SourceSpec {
            id: "demo".into(),
            name: "Demo".into(),
            preset: Some("custom".into()),
            url: format!("http://{addr}/metrics"),
            interval_secs: 1,
            enabled: true,
            include: vec![],
            max_series: 50,
            widgets: Vec::new(),
        };

        write_client_message(
            &mut client_out,
            &ClientMessage::TestSource {
                request_id: 3,
                source: spec.clone(),
            },
        )
        .unwrap();
        match read_agent_message(&mut client_in).unwrap() {
            Some(AgentMessage::TestSourceResponse { request_id, result }) => {
                assert_eq!(request_id, 3);
                assert!(result.ok, "{result:?}");
                assert_eq!(result.series_count, 1);
            }
            other => panic!("expected test source response, got {other:?}"),
        }

        write_client_message(
            &mut client_out,
            &ClientMessage::UpsertSource {
                request_id: 4,
                expected_hash: None,
                source: spec,
            },
        )
        .unwrap();
        match read_agent_message(&mut client_in).unwrap() {
            Some(AgentMessage::UpsertSourceResponse { request_id, result }) => {
                assert_eq!(request_id, 4);
                assert!(result.is_ok(), "{result:?}");
            }
            other => panic!("expected upsert response, got {other:?}"),
        }
        assert!(sources_dir.join("demo.toml").is_file());

        write_client_message(
            &mut client_out,
            &ClientMessage::DeleteSource {
                request_id: 5,
                target: "demo".into(),
            },
        )
        .unwrap();
        match read_agent_message(&mut client_in).unwrap() {
            Some(AgentMessage::DeleteSourceResponse { request_id, result }) => {
                assert_eq!(request_id, 5);
                assert!(result.is_ok(), "{result:?}");
            }
            other => panic!("expected delete response, got {other:?}"),
        }
        assert!(!sources_dir.join("demo.toml").exists());

        drop(client_out);
        server.join().unwrap().unwrap();
    }
}
