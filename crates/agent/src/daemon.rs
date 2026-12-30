//! Long-running daemon owning the 24/7 history lock and a local `0o600` Unix socket, plus the
//! `--stdio` bridge that attaches SSH sessions to it.

use std::{
    env, fs,
    io::{self, Read, Write},
    net::Shutdown,
    os::unix::fs::{DirBuilderExt, PermissionsExt},
    os::unix::net::{UnixListener, UnixStream},
    path::{Path, PathBuf},
    sync::Arc,
    thread,
};

use crate::{
    core::AgentCore,
    session::{self, Access},
};

pub fn default_socket_path() -> PathBuf {
    if unsafe { libc::geteuid() } == 0 {
        return PathBuf::from("/run/whatever-monitor/agent.sock");
    }
    let base = env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| {
            env::var_os("HOME")
                .map(PathBuf::from)
                .filter(|path| path.is_absolute())
                .map(|home| home.join(".local/state"))
        })
        .unwrap_or_else(env::temp_dir);
    base.join("whatever-monitor/agent.sock")
}

pub fn default_history_dir() -> PathBuf {
    let absolute = |name| {
        env::var_os(name)
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
    };
    absolute("XDG_STATE_HOME")
        .or_else(|| Some(absolute("HOME")?.join(".local/state")))
        .unwrap_or_else(|| PathBuf::from("/var/lib"))
        .join("whatever-monitor/history")
}

pub fn run_daemon(
    socket_path: &Path,
    history_dir: PathBuf,
    sources: Arc<monitor_sources::SourceStore>,
) -> io::Result<()> {
    let core = AgentCore::new_with_all_collectors(Some(history_dir), sources);
    // All the time, even with no client.
    core.set_recording(true);
    serve_socket(core, socket_path)
}

pub fn serve_socket(core: Arc<AgentCore>, socket_path: &Path) -> io::Result<()> {
    if let Some(parent) = socket_path.parent() {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(parent)?;
    }
    if socket_path.exists() {
        // Refuse to clobber a socket belonging to a live daemon.
        if UnixStream::connect(socket_path).is_ok() {
            return Err(io::Error::new(
                io::ErrorKind::AddrInUse,
                format!("another daemon is listening on {}", socket_path.display()),
            ));
        }
        let _ = fs::remove_file(socket_path);
    }

    let listener = UnixListener::bind(socket_path)?;
    fs::set_permissions(socket_path, fs::Permissions::from_mode(0o600))?;
    log::info!("listening on {}", socket_path.display());

    for incoming in listener.incoming() {
        match incoming {
            Ok(stream) => {
                let core = core.clone();
                let Ok(reader) = stream.try_clone() else {
                    continue;
                };
                thread::Builder::new()
                    .name("agent-client".to_owned())
                    .spawn(move || {
                        if let Err(error) =
                            session::serve_stream(core, Access::ReadOnly, reader, stream)
                        {
                            log::debug!("client session ended: {error}");
                        }
                    })
                    .ok();
            }
            Err(error) => log::warn!("accept failed: {error}"),
        }
    }
    Ok(())
}

/// If a daemon is listening on `socket_path`, bridges `stdin`/`stdout` to it and returns `Ok(true)`.
/// Returns `Ok(false)` when no daemon is running so the caller can fall back to standalone mode.
pub fn try_bridge_stdio(socket_path: &Path) -> io::Result<bool> {
    let mut stream = match UnixStream::connect(socket_path) {
        Ok(stream) => stream,
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
            ) =>
        {
            return Ok(false);
        }
        Err(error) => return Err(error),
    };

    let mut to_daemon = stream.try_clone()?;
    let writer = thread::Builder::new()
        .name("bridge-in".to_owned())
        .spawn(move || {
            let mut stdin = io::stdin().lock();
            let mut buf = [0u8; 8192];
            while let Ok(n) = stdin.read(&mut buf) {
                if n == 0 || to_daemon.write_all(&buf[..n]).is_err() {
                    break;
                }
                let _ = to_daemon.flush();
            }
            let _ = to_daemon.shutdown(Shutdown::Write);
        })?;

    let mut stdout = io::stdout().lock();
    let mut buf = [0u8; 8192];
    while let Ok(n) = stream.read(&mut buf) {
        if n == 0 || stdout.write_all(&buf[..n]).is_err() {
            break;
        }
        let _ = stdout.flush();
    }
    let _ = stream.shutdown(Shutdown::Both);
    let _ = writer.join();
    Ok(true)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use monitor_core::{Collector, CpuInfo, CpuSnapshot, CpuUsage, Failure, LoadFailure};
    use monitor_protocol::{
        AgentMessage, CHARTS_FEATURE, ClientMessage, PROTOCOL_VERSION, read_agent_message,
        read_magic, write_client_message, write_magic,
    };

    use super::*;

    struct FakeCpu;

    impl LoadFailure for FakeCpu {
        fn load_failures(&self) -> Vec<Failure> {
            Vec::new()
        }
    }

    impl Collector for FakeCpu {
        type Output = CpuSnapshot;

        fn interval(&self) -> Duration {
            Duration::from_millis(20)
        }

        fn collect(&mut self) -> CpuSnapshot {
            CpuSnapshot {
                info: CpuInfo {
                    model: Some("Daemon CPU".into()),
                    cores: 1,
                    threads: 1,
                    ..Default::default()
                }
                .into(),
                usage: Some(CpuUsage {
                    total: 12.5,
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
    fn daemon_socket_serves_handshake_and_live_updates() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("agent.sock");
        let sources =
            monitor_sources::SourceStore::open(dir.path().join("sources.d"), false, false);
        let core = AgentCore::with_collector(FakeCpu, Some(dir.path().join("history")), sources);
        let socket_bg = socket.clone();
        thread::spawn(move || {
            let _ = serve_socket(core, &socket_bg);
        });

        // Wait briefly for the socket to bind.
        let mut client = loop {
            match UnixStream::connect(&socket) {
                Ok(stream) => break stream,
                Err(_) => thread::sleep(Duration::from_millis(10)),
            }
        };
        write_magic(&mut client).unwrap();
        write_client_message(
            &mut client,
            &ClientMessage::Hello {
                version: PROTOCOL_VERSION,
            },
        )
        .unwrap();
        read_magic(&mut client).unwrap();
        match read_agent_message(&mut client).unwrap() {
            Some(AgentMessage::Welcome {
                version, tracks, ..
            }) => {
                assert_eq!(version, PROTOCOL_VERSION);
                assert_eq!(tracks, ["cpu", "external_sources", CHARTS_FEATURE]);
            }
            other => panic!("expected welcome, got {other:?}"),
        }
        write_client_message(
            &mut client,
            &ClientMessage::Subscribe {
                track: "cpu".into(),
            },
        )
        .unwrap();
        assert!(matches!(
            read_agent_message(&mut client).unwrap(),
            Some(AgentMessage::Snapshot { track, .. }) if track == "cpu"
        ));
    }
}
