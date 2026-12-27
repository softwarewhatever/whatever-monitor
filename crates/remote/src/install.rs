//! Installs or updates `whatever-monitor-agent` on a remote host over SSH stdin.

use std::{
    env, fmt, fs,
    io::{Read, Write},
    path::PathBuf,
    process::{Command, Stdio},
};

use crate::{SshTarget, flatpak::host_command};

const MAX_STDERR_BYTES: usize = 4096;

/// Prefix written to stderr by the default remote command when the agent is not installed.
pub(crate) const MISSING_MARKER: &str = "WM_MISSING ";

/// Installs atomically into `/opt/whatever-monitor/` when root, or
/// `$HOME/.local/share/whatever-monitor/` otherwise.
const REMOTE_INSTALL_SCRIPT: &str = r#"if [ "$(id -u)" -eq 0 ]; then dir="/opt/whatever-monitor"; else dir="$HOME/.local/share/whatever-monitor"; fi && mkdir -p "$dir" && tmp="$dir/.whatever-monitor-agent.tmp.$$" && cat > "$tmp" && chmod 755 "$tmp" && mv -f "$tmp" "$dir/whatever-monitor-agent""#;

/// Sets up a systemd service when `systemctl` is available so the agent records 24/7 and survives
/// reboots. Fails softly on non-systemd hosts (containers, Alpine, etc.) so `--stdio` still works.
const REMOTE_SERVICE_SCRIPT: &str = r#"if command -v systemctl >/dev/null 2>&1; then
  if [ "$(id -u)" -eq 0 ]; then
    unit="/etc/systemd/system/whatever-monitor-agent.service"
    cat > "$unit" <<'EOF'
[Unit]
Description=Whatever Monitor Agent
After=network.target

[Service]
Type=simple
ExecStart=/opt/whatever-monitor/whatever-monitor-agent daemon
Restart=always
RestartSec=3

[Install]
WantedBy=multi-user.target
EOF
    systemctl daemon-reload && systemctl enable whatever-monitor-agent.service && systemctl restart whatever-monitor-agent.service || true
  else
    unit_dir="$HOME/.config/systemd/user"
    mkdir -p "$unit_dir"
    cat > "$unit_dir/whatever-monitor-agent.service" <<'EOF'
[Unit]
Description=Whatever Monitor Agent
After=network.target

[Service]
Type=simple
ExecStart=%h/.local/share/whatever-monitor/whatever-monitor-agent daemon
Restart=always
RestartSec=3

[Install]
WantedBy=default.target
EOF
    systemctl --user daemon-reload && systemctl --user enable whatever-monitor-agent.service && systemctl --user restart whatever-monitor-agent.service || true
    command -v loginctl >/dev/null 2>&1 && loginctl enable-linger "$USER" >/dev/null 2>&1 || true
  fi
fi"#;

const REMOTE_VERIFY_SCRIPT: &str = r#"if [ "$(id -u)" -eq 0 ]; then exec /opt/whatever-monitor/whatever-monitor-agent --version; else exec "$HOME/.local/share/whatever-monitor/whatever-monitor-agent" --version; fi"#;

const REMOTE_UNINSTALL_SERVICE_SCRIPT: &str = r#"if command -v systemctl >/dev/null 2>&1; then
  if [ "$(id -u)" -eq 0 ]; then
    systemctl stop whatever-monitor-agent.service 2>/dev/null || true
    systemctl disable whatever-monitor-agent.service 2>/dev/null || true
    rm -f /etc/systemd/system/whatever-monitor-agent.service
    systemctl daemon-reload 2>/dev/null || true
  else
    systemctl --user stop whatever-monitor-agent.service 2>/dev/null || true
    systemctl --user disable whatever-monitor-agent.service 2>/dev/null || true
    rm -f "$HOME/.config/systemd/user/whatever-monitor-agent.service"
    systemctl --user daemon-reload 2>/dev/null || true
  fi
fi
command -v pkill >/dev/null 2>&1 && pkill -x whatever-monitor-agent 2>/dev/null || true"#;

fn remote_remove_files_script(remove_history: bool) -> &'static str {
    if remove_history {
        r#"if [ "$(id -u)" -eq 0 ]; then rm -rf /opt/whatever-monitor /run/whatever-monitor /var/lib/whatever-monitor /etc/whatever-monitor/sources.d "$HOME/.local/bin/whatever-monitor-agent" /usr/local/bin/whatever-monitor-agent "${XDG_STATE_HOME:-$HOME/.local/state}/whatever-monitor" "${XDG_CONFIG_HOME:-$HOME/.config}/whatever-monitor/sources.d"; else rm -rf "$HOME/.local/share/whatever-monitor" "$HOME/.local/bin/whatever-monitor-agent" "${XDG_RUNTIME_DIR:-$HOME/.local/state}/whatever-monitor" "${XDG_STATE_HOME:-$HOME/.local/state}/whatever-monitor" "${XDG_CONFIG_HOME:-$HOME/.config}/whatever-monitor/sources.d"; fi"#
    } else {
        r#"if [ "$(id -u)" -eq 0 ]; then rm -rf /opt/whatever-monitor /run/whatever-monitor "$HOME/.local/bin/whatever-monitor-agent" /usr/local/bin/whatever-monitor-agent; else rm -rf "$HOME/.local/share/whatever-monitor" "$HOME/.local/bin/whatever-monitor-agent" "${XDG_RUNTIME_DIR:-$HOME/.local/state}/whatever-monitor"; fi"#
    }
}

/// Progress step emitted while uninstalling the remote agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UninstallStep {
    StoppingService,
    RemovingFiles,
}

impl UninstallStep {
    pub fn label(&self) -> &'static str {
        match self {
            Self::StoppingService => "Stopping remote agent service…",
            Self::RemovingFiles => "Removing agent files and history…",
        }
    }
}

impl fmt::Display for UninstallStep {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

/// Options controlling how [`install_agent`] obtains and deploys the agent binary.
#[derive(Debug, Clone, Default)]
pub struct InstallOptions {
    /// Remote `uname -m`, if already detected during the connection attempt.
    pub arch: Option<String>,
    /// When true (e.g., on update), rebuilds locally from the workspace checkout if available.
    pub rebuild: bool,
}

/// Progress step emitted while installing or updating the remote agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallStep {
    ProbingArch,
    BuildingBinary,
    LocatingBinary,
    Uploading,
    ConfiguringService,
    Verifying,
}

impl InstallStep {
    pub fn label(&self) -> &'static str {
        match self {
            Self::ProbingArch => "Checking remote architecture…",
            Self::BuildingBinary => "Building static agent binary…",
            Self::LocatingBinary => "Finding agent binary…",
            Self::Uploading => "Uploading agent over SSH…",
            Self::ConfiguringService => "Starting background service…",
            Self::Verifying => "Verifying installed agent…",
        }
    }
}

impl fmt::Display for InstallStep {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

/// Parses `WM_MISSING <arch>` from a remote command's stderr output.
pub(crate) fn parse_missing_marker(stderr: &str) -> Option<String> {
    stderr.lines().find_map(|line| {
        let arch = line.trim().strip_prefix(MISSING_MARKER)?.trim();
        (!arch.is_empty()).then(|| arch.to_owned())
    })
}

/// Maps `uname -m` output to the static musl Rust target triple for the agent binary.
pub fn target_triple_for_arch(arch: &str) -> Result<&'static str, String> {
    match arch.trim() {
        "x86_64" | "amd64" => Ok("x86_64-unknown-linux-musl"),
        "aarch64" | "arm64" => Ok("aarch64-unknown-linux-musl"),
        other => Err(format!("unsupported remote architecture: {other}")),
    }
}

fn find_workspace_root() -> Option<PathBuf> {
    let mut starts = Vec::new();
    if let Ok(cwd) = env::current_dir() {
        starts.push(cwd);
    }
    if let Ok(exe) = env::current_exe()
        && let Some(dir) = exe.parent()
    {
        starts.push(dir.to_path_buf());
    }
    for start in starts {
        for ancestor in start.ancestors() {
            if ancestor.join("crates/agent/Cargo.toml").is_file() {
                return Some(ancestor.to_path_buf());
            }
        }
    }
    None
}

/// Builds the static musl agent binary from the local workspace checkout.
fn build_local_agent_binary(triple: &str) -> Result<PathBuf, String> {
    let root = find_workspace_root().ok_or_else(|| {
        format!(
            "no static agent binary found for {triple} and no local workspace checkout to build it from"
        )
    })?;
    let _ = Command::new("rustup")
        .args(["target", "add", triple])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    let output = Command::new("cargo")
        .current_dir(&root)
        .args([
            "build",
            "--release",
            "--target",
            triple,
            "-p",
            "whatever-monitor-agent",
        ])
        .output()
        .map_err(|error| format!("could not run cargo to build agent: {error}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        return Err(format!("failed to build agent for {triple}: {stderr}"));
    }
    let path = root
        .join("target")
        .join(triple)
        .join("release")
        .join("whatever-monitor-agent");
    if path.is_file() {
        Ok(path)
    } else {
        Err(format!("built agent binary missing at {}", path.display()))
    }
}

/// Searches standard local locations for a prebuilt static musl agent binary.
///
/// Intentionally does not fall back to dynamically linked glibc binaries because the host's glibc
/// may be newer than the remote VPS's glibc.
pub fn find_local_agent_binary(triple: &str) -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(explicit) = env::var_os("WHATEVER_MONITOR_AGENT_BIN") {
        candidates.push(PathBuf::from(explicit));
    }
    if let Ok(exe) = env::current_exe()
        && let Some(exe_dir) = exe.parent()
    {
        candidates.push(exe_dir.join(format!("whatever-monitor-agent-{triple}")));
        if let Some(target_dir) = exe_dir.parent() {
            candidates.push(
                target_dir
                    .join(triple)
                    .join("release")
                    .join("whatever-monitor-agent"),
            );
        }
    }
    if let Ok(cwd) = env::current_dir() {
        candidates.push(
            cwd.join("target")
                .join(triple)
                .join("release")
                .join("whatever-monitor-agent"),
        );
    }
    if let Some(cache) = env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| {
            env::var_os("HOME")
                .map(PathBuf::from)
                .filter(|path| path.is_absolute())
                .map(|home| home.join(".cache"))
        })
    {
        candidates.push(
            cache
                .join("whatever-monitor")
                .join("agents")
                .join(format!("v{}", env!("CARGO_PKG_VERSION")))
                .join(format!("whatever-monitor-agent-{triple}")),
        );
    }
    candidates.into_iter().find(|path| path.is_file())
}

fn ssh_base(target: &SshTarget, remote_cmd: &str) -> Command {
    let mut cmd = host_command("ssh");
    cmd.args([
        "-T",
        "-o",
        "BatchMode=yes",
        "-o",
        "ConnectTimeout=10",
        "--",
        &target.address,
        remote_cmd,
    ]);
    cmd
}

fn probe_remote_arch(target: &SshTarget) -> Result<String, String> {
    let output = ssh_base(target, "uname -m")
        .output()
        .map_err(|error| format!("could not start ssh: {error}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        return Err(if stderr.is_empty() {
            format!("ssh exited with {}", output.status)
        } else {
            stderr
        });
    }
    let arch = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if arch.is_empty() {
        return Err("remote did not report an architecture".to_owned());
    }
    Ok(arch)
}

fn upload_binary_with_command(mut cmd: Command, binary: &[u8]) -> Result<(), String> {
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("could not start upload command: {error}"))?;

    let write_result = child.stdin.take().map(|mut stdin| stdin.write_all(binary));
    let mut stderr_bytes = Vec::new();
    if let Some(err) = child.stderr.take() {
        let _ = err
            .take(MAX_STDERR_BYTES as u64)
            .read_to_end(&mut stderr_bytes);
    }
    let status = child
        .wait()
        .map_err(|error| format!("failed waiting for upload: {error}"))?;
    if let Some(Err(ref error)) = write_result
        && !status.success()
    {
        let stderr = String::from_utf8_lossy(&stderr_bytes).trim().to_owned();
        return Err(if stderr.is_empty() {
            format!("upload failed: {error}")
        } else {
            stderr
        });
    }
    if !status.success() {
        let stderr = String::from_utf8_lossy(&stderr_bytes).trim().to_owned();
        return Err(if stderr.is_empty() {
            format!("upload exited with {status}")
        } else {
            stderr
        });
    }
    if let Some(Err(error)) = write_result {
        return Err(format!("upload write failed: {error}"));
    }
    Ok(())
}

/// Detects remote arch (if needed), locates or builds the static musl agent binary locally,
/// uploads it atomically into `/opt/whatever-monitor/` (or `$HOME/.local/share/whatever-monitor/`),
/// configures the `systemd` background service if available, and verifies `--version`.
pub fn install_agent(
    target: &SshTarget,
    options: InstallOptions,
    mut on_step: impl FnMut(InstallStep),
) -> Result<(), String> {
    let arch = match options.arch {
        Some(arch) => arch,
        None => {
            on_step(InstallStep::ProbingArch);
            probe_remote_arch(target)?
        }
    };

    on_step(InstallStep::LocatingBinary);
    let triple = target_triple_for_arch(&arch)?;
    let path = if options.rebuild {
        on_step(InstallStep::BuildingBinary);
        match build_local_agent_binary(triple) {
            Ok(path) => path,
            Err(build_err) => find_local_agent_binary(triple).ok_or(build_err)?,
        }
    } else {
        match find_local_agent_binary(triple) {
            Some(path) => path,
            None => {
                on_step(InstallStep::BuildingBinary);
                build_local_agent_binary(triple)?
            }
        }
    };
    let binary =
        fs::read(&path).map_err(|error| format!("could not read {}: {error}", path.display()))?;

    on_step(InstallStep::Uploading);
    upload_binary_with_command(ssh_base(target, REMOTE_INSTALL_SCRIPT), &binary)?;

    on_step(InstallStep::ConfiguringService);
    if let Err(error) = ssh_base(target, REMOTE_SERVICE_SCRIPT).output() {
        log::warn!("could not configure systemd service: {error}");
    }

    on_step(InstallStep::Verifying);
    let output = ssh_base(target, REMOTE_VERIFY_SCRIPT)
        .output()
        .map_err(|error| format!("could not verify remote agent: {error}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        return Err(if stderr.is_empty() {
            format!("remote agent verification failed ({})", output.status)
        } else {
            format!("remote agent verification failed: {stderr}")
        });
    }
    Ok(())
}

/// Stops/removes the `systemd` unit (if present), stops running agent processes, and deletes the
/// installed agent binaries, socket directory, and optionally recorded history.
pub fn uninstall_agent(
    target: &SshTarget,
    remove_history: bool,
    mut on_step: impl FnMut(UninstallStep),
) -> Result<(), String> {
    on_step(UninstallStep::StoppingService);
    let output = ssh_base(target, REMOTE_UNINSTALL_SERVICE_SCRIPT)
        .output()
        .map_err(|error| format!("could not stop remote agent: {error}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        return Err(if stderr.is_empty() {
            format!("failed stopping remote agent ({})", output.status)
        } else {
            stderr
        });
    }

    on_step(UninstallStep::RemovingFiles);
    let output = ssh_base(target, remote_remove_files_script(remove_history))
        .output()
        .map_err(|error| format!("could not remove remote agent files: {error}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        return Err(if stderr.is_empty() {
            format!("failed removing remote agent files ({})", output.status)
        } else {
            stderr
        });
    }
    Ok(())
}

/// Helper used by tests to validate the install script against a custom target directory.
#[cfg(test)]
fn install_script_for_dir(dir: &std::path::Path) -> String {
    format!(
        r#"dir="{}" && mkdir -p "$dir" && tmp="$dir/.whatever-monitor-agent.tmp.$$" && cat > "$tmp" && chmod 755 "$tmp" && mv -f "$tmp" "$dir/whatever-monitor-agent""#,
        dir.display()
    )
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    #[test]
    fn parses_missing_marker_from_stderr() {
        assert_eq!(
            parse_missing_marker("WM_MISSING x86_64\n"),
            Some("x86_64".into())
        );
        assert_eq!(
            parse_missing_marker("warning\nWM_MISSING aarch64\n"),
            Some("aarch64".into())
        );
        assert_eq!(parse_missing_marker("permission denied\n"), None);
        assert_eq!(parse_missing_marker("WM_MISSING   \n"), None);
    }

    #[test]
    fn maps_architectures_to_musl_triples() {
        assert_eq!(
            target_triple_for_arch("x86_64"),
            Ok("x86_64-unknown-linux-musl")
        );
        assert_eq!(
            target_triple_for_arch("amd64"),
            Ok("x86_64-unknown-linux-musl")
        );
        assert_eq!(
            target_triple_for_arch("aarch64"),
            Ok("aarch64-unknown-linux-musl")
        );
        assert_eq!(
            target_triple_for_arch("arm64"),
            Ok("aarch64-unknown-linux-musl")
        );
        assert!(target_triple_for_arch("riscv64").is_err());
    }

    #[test]
    fn uploads_atomically_into_dedicated_folder_with_executable_permissions() {
        let dir = tempfile::tempdir().unwrap();
        let target_dir = dir.path().join("whatever-monitor");
        let mut cmd = Command::new("sh");
        cmd.arg("-c").arg(install_script_for_dir(&target_dir));
        let payload = b"#!/bin/sh\necho fake-agent\n";
        upload_binary_with_command(cmd, payload).unwrap();

        let dest = target_dir.join("whatever-monitor-agent");
        assert_eq!(fs::read(&dest).unwrap(), payload);
        let mode = fs::metadata(&dest).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o755);
    }

    #[test]
    fn non_root_uninstall_removes_agent_and_history() {
        let dir = tempfile::tempdir().unwrap();
        let share = dir.path().join(".local/share/whatever-monitor");
        let legacy = dir.path().join(".local/bin/whatever-monitor-agent");
        let state = dir.path().join(".local/state/whatever-monitor/history");
        let sources = dir.path().join(".config/whatever-monitor/sources.d");
        fs::create_dir_all(&share).unwrap();
        fs::create_dir_all(legacy.parent().unwrap()).unwrap();
        fs::create_dir_all(&state).unwrap();
        fs::create_dir_all(&sources).unwrap();
        fs::write(share.join("whatever-monitor-agent"), b"bin").unwrap();
        fs::write(&legacy, b"legacy").unwrap();
        fs::write(state.join("data"), b"hist").unwrap();
        fs::write(sources.join("pg.toml"), b"name = \"pg\"\n").unwrap();

        let status = Command::new("sh")
            .arg("-c")
            .arg(
                r#"rm -rf "$HOME/.local/share/whatever-monitor" "$HOME/.local/bin/whatever-monitor-agent" "${XDG_RUNTIME_DIR:-$HOME/.local/state}/whatever-monitor" "${XDG_STATE_HOME:-$HOME/.local/state}/whatever-monitor" "${XDG_CONFIG_HOME:-$HOME/.config}/whatever-monitor/sources.d""#,
            )
            .env("HOME", dir.path())
            .env_remove("XDG_RUNTIME_DIR")
            .env_remove("XDG_STATE_HOME")
            .env_remove("XDG_CONFIG_HOME")
            .status()
            .unwrap();
        assert!(status.success());
        assert!(!share.exists());
        assert!(!legacy.exists());
        assert!(!state.exists());
        assert!(!sources.exists());
    }
}
