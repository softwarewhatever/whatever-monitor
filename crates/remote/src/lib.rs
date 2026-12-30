//! Connects to a remote `whatever-monitor-agent` over system `ssh` stdio.

mod flatpak;
mod install;

use std::{
    collections::BTreeSet,
    io::Read,
    process::{Child, ChildStdin, Command, Stdio},
    sync::{Arc, Mutex, PoisonError},
    thread::{self, JoinHandle},
};

use async_channel::Receiver;
pub use flatpak::Flatpak;
pub use install::{
    InstallOptions, InstallStep, UninstallStep, find_local_agent_binary, install_agent,
    target_triple_for_arch, uninstall_agent,
};
use monitor_core::{
    Control, ControlFailure, LongCharts, SourceProbeResult, SourceSpec, SourcesList, Timestamp,
};
use monitor_protocol::{
    AgentMessage, ClientMessage, PROTOCOL_VERSION, ProtocolError, TrackRecords, read_agent_message,
    read_magic, write_client_message, write_magic,
};

const MAX_STDERR_BYTES: usize = 4096;

/// Default remote command: check the dedicated install folders first, then legacy paths and `PATH`,
/// otherwise emit `WM_MISSING <arch>` to stderr so the desktop app can offer one-click install.
const DEFAULT_REMOTE_AGENT: &str = r#"if [ -x /opt/whatever-monitor/whatever-monitor-agent ]; then exec /opt/whatever-monitor/whatever-monitor-agent --stdio; elif [ -x "$HOME/.local/share/whatever-monitor/whatever-monitor-agent" ]; then exec "$HOME/.local/share/whatever-monitor/whatever-monitor-agent" --stdio; elif [ -x "$HOME/.local/bin/whatever-monitor-agent" ]; then exec "$HOME/.local/bin/whatever-monitor-agent" --stdio; elif [ -x /usr/local/bin/whatever-monitor-agent ]; then exec /usr/local/bin/whatever-monitor-agent --stdio; elif command -v whatever-monitor-agent >/dev/null 2>&1; then exec whatever-monitor-agent --stdio; else printf 'WM_MISSING %s\n' "$(uname -m)" >&2; exit 127; fi"#;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SshTarget {
    pub address: String,
    pub remote_command: Option<String>,
}

impl SshTarget {
    pub fn new(address: impl Into<String>) -> Self {
        Self {
            address: address.into(),
            remote_command: None,
        }
    }

    pub fn command(&self) -> Command {
        let mut cmd = flatpak::host_command("ssh");
        cmd.args([
            "-T",
            "-o",
            "BatchMode=yes",
            "-o",
            "ConnectTimeout=10",
            "-o",
            "ServerAliveInterval=15",
            "-o",
            "ServerAliveCountMax=3",
            "--",
            &self.address,
            self.remote_command
                .as_deref()
                .unwrap_or(DEFAULT_REMOTE_AGENT),
        ]);
        cmd
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallReason {
    Missing,
    VersionMismatch { local: u16, remote: u16 },
}

#[derive(Debug, Clone, PartialEq)]
pub enum RemoteEvent {
    Connected {
        tracks: Vec<String>,
        read_only: bool,
        history_start: Option<Timestamp>,
        can_configure_sources: bool,
    },
    NeedsInstall {
        arch: Option<String>,
        reason: InstallReason,
    },
    Snapshot {
        track: String,
        version: u16,
        timestamp: Timestamp,
        payload: Vec<u8>,
    },
    SurveyResponse {
        request_id: u64,
        history_start: Option<Timestamp>,
        made: Timestamp,
        recorded: Vec<(Timestamp, Timestamp)>,
        levels: Vec<(Timestamp, f32)>,
    },
    MomentResponse {
        request_id: u64,
        records: Vec<TrackRecords>,
    },
    SourcesListResponse {
        request_id: u64,
        list: SourcesList,
    },
    UpsertSourceResponse {
        request_id: u64,
        result: Result<String, String>,
    },
    DeleteSourceResponse {
        request_id: u64,
        result: Result<(), String>,
    },
    TestSourceResponse {
        request_id: u64,
        result: SourceProbeResult,
    },
    ControlResponse {
        request_id: u64,
        result: Result<(), ControlFailure>,
    },
    ChartsResponse {
        request_id: u64,
        charts: Vec<(String, LongCharts)>,
    },
    Disconnected(String),
}

struct WriterState {
    stdin: Option<ChildStdin>,
    connected: bool,
    wanted: BTreeSet<String>,
    /// Only for an agent that leaves it to the app.
    recording: Option<bool>,
}

/// An active SSH stdio session. Dropping it closes stdin and terminates the child process.
pub struct RemoteSession {
    writer: Arc<Mutex<WriterState>>,
    child: Arc<Mutex<Option<Child>>>,
    reader: Option<JoinHandle<()>>,
}

impl RemoteSession {
    pub fn connect_ssh(target: SshTarget) -> (Self, Receiver<RemoteEvent>) {
        Self::connect_command(target.command())
    }

    pub fn connect_command(mut command: Command) -> (Self, Receiver<RemoteEvent>) {
        let (tx, rx) = async_channel::unbounded();
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        let writer = Arc::new(Mutex::new(WriterState {
            stdin: None,
            connected: false,
            wanted: BTreeSet::new(),
            recording: None,
        }));
        let child_slot: Arc<Mutex<Option<Child>>> = Arc::new(Mutex::new(None));

        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(error) => {
                let _ = tx.send_blocking(RemoteEvent::Disconnected(format!(
                    "could not start {}: {error}",
                    command.get_program().display()
                )));
                return (
                    Self {
                        writer,
                        child: child_slot,
                        reader: None,
                    },
                    rx,
                );
            }
        };

        let stdin = child.stdin.take();
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        *writer.lock().unwrap_or_else(PoisonError::into_inner) = WriterState {
            stdin,
            connected: false,
            wanted: BTreeSet::new(),
            recording: None,
        };
        *child_slot.lock().unwrap_or_else(PoisonError::into_inner) = Some(child);

        let stderr_text = Arc::new(Mutex::new(String::new()));
        let stderr_reader = stderr.map(|err| {
            let text = stderr_text.clone();
            thread::Builder::new()
                .name("remote-stderr".to_owned())
                .spawn(move || {
                    let mut buf = Vec::new();
                    let _ = err.take(MAX_STDERR_BYTES as u64).read_to_end(&mut buf);
                    let trimmed = String::from_utf8_lossy(&buf).trim().to_owned();
                    *text.lock().unwrap_or_else(PoisonError::into_inner) = trimmed;
                })
                .ok()
        });

        let writer_for_reader = writer.clone();
        let child_for_reader = child_slot.clone();
        let reader = thread::Builder::new()
            .name("remote-reader".to_owned())
            .spawn(move || {
                let result = match stdout {
                    Some(mut stdout) => run_session(&mut stdout, &writer_for_reader, &tx),
                    None => Err(SessionExit::Error("missing stdout pipe".to_owned())),
                };
                if let Some(Some(handle)) = stderr_reader {
                    let _ = handle.join();
                }
                let stderr_msg = stderr_text
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .clone();
                let terminal_event = match result {
                    Err(SessionExit::VersionMismatch { local, remote }) => {
                        RemoteEvent::NeedsInstall {
                            arch: None,
                            reason: InstallReason::VersionMismatch { local, remote },
                        }
                    }
                    _ if install::parse_missing_marker(&stderr_msg).is_some() => {
                        RemoteEvent::NeedsInstall {
                            arch: install::parse_missing_marker(&stderr_msg),
                            reason: InstallReason::Missing,
                        }
                    }
                    Ok(()) if !stderr_msg.is_empty() => RemoteEvent::Disconnected(stderr_msg),
                    Ok(()) => RemoteEvent::Disconnected("connection closed".to_owned()),
                    Err(SessionExit::Error(err)) if !stderr_msg.is_empty() => {
                        // Both only mean that SSH was over by then. It said why.
                        let is_over = ["failed to fill whole buffer", "Broken pipe"];
                        if is_over.iter().any(|over| err.contains(over)) {
                            RemoteEvent::Disconnected(stderr_msg)
                        } else {
                            RemoteEvent::Disconnected(format!("{err}: {stderr_msg}"))
                        }
                    }
                    Err(SessionExit::Error(err)) => RemoteEvent::Disconnected(err),
                };
                let _ = tx.send_blocking(terminal_event);
                let mut child = child_for_reader
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                if let Some(mut child) = child.take() {
                    let _ = child.kill();
                    let _ = child.wait();
                }
            })
            .ok();

        (
            Self {
                writer,
                child: child_slot,
                reader,
            },
            rx,
        )
    }

    /// Ends the connection without waiting for anyone. The reader then reports that it is over.
    pub fn close(&self) {
        // First, so that nobody is left writing to a connection that takes nothing anymore.
        let child = self
            .child
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(mut child) = child {
            let _ = child.kill();
            let _ = child.wait();
        }
        let mut state = self.writer.lock().unwrap_or_else(PoisonError::into_inner);
        state.stdin.take();
    }

    pub fn subscribe(&self, track: &str) {
        let mut state = self.writer.lock().unwrap_or_else(PoisonError::into_inner);
        if state.wanted.insert(track.to_owned())
            && state.connected
            && let Some(stdin) = state.stdin.as_mut()
        {
            let _ = write_client_message(
                stdin,
                &ClientMessage::Subscribe {
                    track: track.to_owned(),
                },
            );
        }
    }

    pub fn unsubscribe(&self, track: &str) {
        let mut state = self.writer.lock().unwrap_or_else(PoisonError::into_inner);
        if state.wanted.remove(track)
            && state.connected
            && let Some(stdin) = state.stdin.as_mut()
        {
            let _ = write_client_message(
                stdin,
                &ClientMessage::Unsubscribe {
                    track: track.to_owned(),
                },
            );
        }
    }

    pub fn request_survey(
        &self,
        request_id: u64,
        from: Timestamp,
        to: Timestamp,
        levels_every_ms: Option<u64>,
    ) -> Result<(), String> {
        let mut state = self.writer.lock().unwrap_or_else(PoisonError::into_inner);
        if !state.connected {
            return Err("not connected".to_owned());
        }
        let stdin = state
            .stdin
            .as_mut()
            .ok_or_else(|| "connection closed".to_owned())?;
        write_client_message(
            stdin,
            &ClientMessage::Survey {
                request_id,
                from,
                to,
                levels_every_ms,
            },
        )
        .map_err(|error| error.to_string())
    }

    pub fn request_moment(&self, request_id: u64, moment: Timestamp) -> Result<(), String> {
        let mut state = self.writer.lock().unwrap_or_else(PoisonError::into_inner);
        if !state.connected {
            return Err("not connected".to_owned());
        }
        let stdin = state
            .stdin
            .as_mut()
            .ok_or_else(|| "connection closed".to_owned())?;
        write_client_message(stdin, &ClientMessage::RestoreMoment { request_id, moment })
            .map_err(|error| error.to_string())
    }

    /// Only for an agent that has [`monitor_protocol::CHARTS_FEATURE`] among its tracks.
    pub fn request_charts(
        &self,
        request_id: u64,
        tracks: Vec<String>,
        to: Timestamp,
        slot_ms: u64,
    ) -> Result<(), String> {
        self.send_when_connected(&ClientMessage::Charts {
            request_id,
            tracks,
            to,
            slot_ms,
        })
    }

    pub fn request_list_sources(&self, request_id: u64) -> Result<(), String> {
        self.send_when_connected(&ClientMessage::ListSources { request_id })
    }

    pub fn request_upsert_source(
        &self,
        request_id: u64,
        expected_hash: Option<String>,
        source: SourceSpec,
    ) -> Result<(), String> {
        self.send_when_connected(&ClientMessage::UpsertSource {
            request_id,
            expected_hash,
            source,
        })
    }

    pub fn request_delete_source(&self, request_id: u64, target: String) -> Result<(), String> {
        self.send_when_connected(&ClientMessage::DeleteSource { request_id, target })
    }

    pub fn request_test_source(&self, request_id: u64, source: SourceSpec) -> Result<(), String> {
        self.send_when_connected(&ClientMessage::TestSource { request_id, source })
    }

    /// Tells the agent whether to record, now or once connected. Only one that runs next to the app
    /// understands it.
    pub fn set_recording(&self, on: bool) {
        let mut state = self.writer.lock().unwrap_or_else(PoisonError::into_inner);
        if state.recording.replace(on) != Some(on)
            && state.connected
            && let Some(stdin) = state.stdin.as_mut()
        {
            let _ = write_client_message(stdin, &ClientMessage::SetRecording { on });
        }
    }

    /// Only an agent that runs next to the app understands it.
    pub fn request_control(&self, request_id: u64, control: Control) -> Result<(), String> {
        self.send_when_connected(&ClientMessage::Control {
            request_id,
            control,
        })
    }

    fn send_when_connected(&self, message: &ClientMessage) -> Result<(), String> {
        let mut state = self.writer.lock().unwrap_or_else(PoisonError::into_inner);
        if !state.connected {
            return Err("not connected".to_owned());
        }
        let stdin = state
            .stdin
            .as_mut()
            .ok_or_else(|| "connection closed".to_owned())?;
        write_client_message(stdin, message).map_err(|error| error.to_string())
    }
}

impl Drop for RemoteSession {
    fn drop(&mut self) {
        self.close();
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
    }
}

/// Whether connecting again later may work, after it failed because of `reason`. Otherwise someone
/// has to change something first, and a host may ban whoever keeps trying to log in.
pub fn retry_may_help(reason: &str) -> bool {
    const LASTING: [&str; 8] = [
        "permission denied",
        "too many authentication failures",
        "host key verification failed",
        "unable to negotiate",
        "bad configuration option",
        "could not start",
        // The sandbox may not reach the machine.
        "portal call failed",
        // Something in the shell's startup files of the host prints to stdout.
        "unexpected stream header",
    ];
    let reason = reason.to_ascii_lowercase();
    !LASTING.iter().any(|lasting| reason.contains(lasting))
}

enum SessionExit {
    VersionMismatch { local: u16, remote: u16 },
    Error(String),
}

fn run_session(
    stdout: &mut impl Read,
    writer: &Arc<Mutex<WriterState>>,
    tx: &async_channel::Sender<RemoteEvent>,
) -> Result<(), SessionExit> {
    {
        let mut state = writer.lock().unwrap_or_else(PoisonError::into_inner);
        let stdin = state
            .stdin
            .as_mut()
            .ok_or_else(|| SessionExit::Error("missing stdin pipe".to_owned()))?;
        write_magic(stdin).map_err(|error| SessionExit::Error(error.to_string()))?;
        write_client_message(
            stdin,
            &ClientMessage::Hello {
                version: PROTOCOL_VERSION,
            },
        )
        .map_err(|error| SessionExit::Error(error.to_string()))?;
    }

    read_magic(stdout).map_err(|error| SessionExit::Error(error.to_string()))?;
    let Some(AgentMessage::Welcome {
        version,
        tracks,
        read_only,
        history_start,
        can_configure_sources,
    }) = read_agent_message(stdout).map_err(|error| SessionExit::Error(error.to_string()))?
    else {
        return Err(SessionExit::Error(
            ProtocolError::UnexpectedMessage.to_string(),
        ));
    };

    if version != PROTOCOL_VERSION {
        return Err(SessionExit::VersionMismatch {
            local: PROTOCOL_VERSION,
            remote: version,
        });
    }

    // Flush any subscriptions requested while the SSH handshake was in flight.
    {
        let mut state = writer.lock().unwrap_or_else(PoisonError::into_inner);
        state.connected = true;
        let wanted: Vec<String> = state.wanted.iter().cloned().collect();
        let recording = state.recording;
        if let Some(stdin) = state.stdin.as_mut() {
            if let Some(on) = recording {
                let _ = write_client_message(stdin, &ClientMessage::SetRecording { on });
            }
            for track in wanted {
                let _ = write_client_message(stdin, &ClientMessage::Subscribe { track });
            }
        }
    }

    let _ = tx.send_blocking(RemoteEvent::Connected {
        tracks,
        read_only,
        history_start,
        can_configure_sources,
    });

    loop {
        match read_agent_message(stdout) {
            Ok(Some(AgentMessage::Snapshot {
                track,
                version,
                timestamp,
                payload,
            })) => {
                if tx
                    .send_blocking(RemoteEvent::Snapshot {
                        track,
                        version,
                        timestamp,
                        payload,
                    })
                    .is_err()
                {
                    return Ok(());
                }
            }
            Ok(Some(AgentMessage::SurveyResponse {
                request_id,
                history_start,
                made,
                recorded,
                levels,
            })) => {
                if tx
                    .send_blocking(RemoteEvent::SurveyResponse {
                        request_id,
                        history_start,
                        made,
                        recorded,
                        levels,
                    })
                    .is_err()
                {
                    return Ok(());
                }
            }
            Ok(Some(AgentMessage::MomentResponse {
                request_id,
                records,
            })) => {
                if tx
                    .send_blocking(RemoteEvent::MomentResponse {
                        request_id,
                        records,
                    })
                    .is_err()
                {
                    return Ok(());
                }
            }
            Ok(Some(AgentMessage::SourcesListResponse { request_id, list })) => {
                if tx
                    .send_blocking(RemoteEvent::SourcesListResponse { request_id, list })
                    .is_err()
                {
                    return Ok(());
                }
            }
            Ok(Some(AgentMessage::UpsertSourceResponse { request_id, result })) => {
                if tx
                    .send_blocking(RemoteEvent::UpsertSourceResponse { request_id, result })
                    .is_err()
                {
                    return Ok(());
                }
            }
            Ok(Some(AgentMessage::DeleteSourceResponse { request_id, result })) => {
                if tx
                    .send_blocking(RemoteEvent::DeleteSourceResponse { request_id, result })
                    .is_err()
                {
                    return Ok(());
                }
            }
            Ok(Some(AgentMessage::TestSourceResponse { request_id, result })) => {
                if tx
                    .send_blocking(RemoteEvent::TestSourceResponse { request_id, result })
                    .is_err()
                {
                    return Ok(());
                }
            }
            Ok(Some(AgentMessage::ControlResponse { request_id, result })) => {
                if tx
                    .send_blocking(RemoteEvent::ControlResponse { request_id, result })
                    .is_err()
                {
                    return Ok(());
                }
            }
            Ok(Some(AgentMessage::ChartsResponse { request_id, charts })) => {
                if tx
                    .send_blocking(RemoteEvent::ChartsResponse { request_id, charts })
                    .is_err()
                {
                    return Ok(());
                }
            }
            Ok(Some(AgentMessage::Error { message })) => {
                log::warn!("remote agent error: {message}");
            }
            Ok(Some(AgentMessage::Welcome { .. })) => {
                return Err(SessionExit::Error(
                    ProtocolError::UnexpectedMessage.to_string(),
                ));
            }
            Ok(None) => return Ok(()),
            Err(error) => return Err(SessionExit::Error(error.to_string())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ssh_command_uses_non_interactive_hardened_flags() {
        let target = SshTarget::new("ops@example.com");
        let cmd = target.command();
        assert_eq!(cmd.get_program(), "ssh");
        let args: Vec<_> = cmd
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert!(args.contains(&"-T".into()));
        assert!(args.contains(&"BatchMode=yes".into()));
        assert!(args.contains(&"ServerAliveInterval=15".into()));
        assert!(args.contains(&"--".into()));
        assert!(args.contains(&"ops@example.com".into()));
    }

    #[test]
    fn only_what_may_pass_is_worth_a_retry() {
        for passing in [
            "ssh: connect to host example.com port 22: Connection refused",
            "ssh: Could not resolve hostname example.com: Temporary failure in name resolution",
            "Timeout, server example.com not responding.",
            "connection closed",
        ] {
            assert!(retry_may_help(passing), "{passing}");
        }
        for lasting in [
            "ops@example.com: Permission denied (publickey).",
            "Host key verification failed.",
            "Received disconnect from 10.0.0.1 port 22:2: Too many authentication failures",
        ] {
            assert!(!retry_may_help(lasting), "{lasting}");
        }
    }

    #[test]
    fn a_closed_session_reports_its_end() {
        let mut cmd = Command::new("sleep");
        cmd.arg("60");
        let (session, rx) = RemoteSession::connect_command(cmd);
        session.close();
        assert!(matches!(
            rx.recv_blocking().unwrap(),
            RemoteEvent::Disconnected(_)
        ));
    }

    #[test]
    fn captures_stderr_when_remote_command_fails() {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "echo 'permission denied' >&2; exit 255"]);
        let (_session, rx) = RemoteSession::connect_command(cmd);
        let event = rx.recv_blocking().unwrap();
        match event {
            RemoteEvent::Disconnected(reason) => {
                assert!(reason.contains("permission denied"), "{reason}");
            }
            other => panic!("expected disconnect, got {other:?}"),
        }
    }

    #[test]
    fn rejects_stray_stdout_noise_as_invalid_magic() {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "echo 'MOTD banner'"]);
        let (_session, rx) = RemoteSession::connect_command(cmd);
        let event = rx.recv_blocking().unwrap();
        match event {
            RemoteEvent::Disconnected(reason) => {
                assert!(reason.contains("unexpected stream header"), "{reason}");
            }
            other => panic!("expected disconnect, got {other:?}"),
        }
    }

    #[test]
    fn emits_needs_install_when_remote_reports_missing_marker() {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "printf 'WM_MISSING x86_64\\n' >&2; exit 127"]);
        let (_session, rx) = RemoteSession::connect_command(cmd);
        let event = rx.recv_blocking().unwrap();
        assert_eq!(
            event,
            RemoteEvent::NeedsInstall {
                arch: Some("x86_64".into()),
                reason: InstallReason::Missing,
            }
        );
    }
}
