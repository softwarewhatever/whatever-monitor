# Remote Architecture & Roadmap

## 1. Core vs. App ("Security Camera" Model)

`whatever-monitor` separates the **data producer** from the **viewer**:

- **Core / Agent (the camera):** runs headless on a VPS or on the local machine. It collects OS metrics and external sources continuously, records them to disk via `monitor-history`, and streams updates on demand when a client subscribes.
- **Desktop App (the screen):** native GPUI client. It selects a host once (local or remote) and renders data identically from either source.

## 2. The `Backend` Boundary

The desktop app talks to a single remote-first trait: `Arc<dyn Backend>`.

- `LocalBackend` runs `monitor-core::Engine` and `monitor-history::Recorder` in-process with zero serialization or network overhead. It is always `ConnectionState::Connected` and read-write.
- `RemoteBackend` connects to a remote agent over SSH stdio, deserializes versioned `Recordable` frames, and forwards `BackendEvent`s into the exact same channel/event loop.

- In a Flatpak, `RemoteBackend::run_local` takes the place of `LocalBackend`: it runs `whatever-monitor-agent local` outside the sandbox. Only that agent may be told to record (`SetRecording`) and to act on the machine (`Control`). The agent of a server refuses both.

`Hub` and `TimeMachine` only know `Arc<dyn Backend>`. Views only subscribe to `Hub` and observe `TimeMachine` — they never branch on local vs. remote.

### Remote-First Semantics Built into `Backend`

- **Connection state:** `ConnectionState::{Connecting, NeedsInstall, Installing, Connected, Reconnecting, Disconnected}`, exposed as an observable GPUI entity on `Hub`.
- **Every server stays connected** (`ServersConfig::keep_connected`): `ServerManager` keeps one `Hub` and `RemoteBackend` per server for as long as it is configured. Selecting a machine only changes which hub is shown.
- **Every machine keeps running** with the same setting: `Hub::keep_running` wants every topic of every machine, local or remote, shown or not. Charts then have no gaps, nothing is fetched again when another machine is shown, and the sidebar shows the charts of all of them. With the setting off, only the selected machine is measured, and only what its views ask for.
- **Reconnecting:** a lost connection is made again inside the same `RemoteBackend`, after 1, 2, 5, 10, 30 and then every 60 seconds, and the wanted topics are subscribed to again. What the user has to fix first (a refused key, a changed host key, a missing agent) is not retried, as hosts may ban whoever keeps failing to log in.
- **Read-only enforcement:** `Backend::is_read_only()` disables live system actions (process signals, container control) centrally in `ControlMenu`.
- **Async, fallible history:** `restore_moment()` and `survey()` return `Result<_, HistoryError>` and run on a background executor so network latency or disconnects never block the UI or masquerade as "nothing was recorded".
- **Demand-driven subscriptions:** `set_topic_wanted(topic, wanted)` lets the agent only stream topics that are wanted. A client too slow for them misses snapshots, but stays subscribed.

## 3. Crate Roadmap

Existing crates stay unchanged in responsibility:

| Crate | Role |
|---|---|
| `crates/core` | Snapshots, `Collector`, `Engine`, `Recordable`, `LoadFailure` (no GPUI) |
| `crates/history` | `Recorder`, `Timeline`, segmented append-only `Store` (no GPUI) |
| `crates/linux` | Linux `/proc` & `/sys` collectors |
| `crates/windows` | Windows collectors |
| `crates/design` | Material 3 Expressive theme and GPUI components |
| `crates/app` | Desktop GUI shell using `Backend`, `Hub`, `TimeMachine`, views |

New headless crates (all zero-GPUI):

| Crate | Role |
|---|---|
| `crates/protocol` | Magic header, protocol version handshake, `Recordable` frame codec, history RPC messages |
| `crates/remote` | System `ssh -T -o BatchMode=yes` connector with lifecycle progress; later: auto-install & auto-upgrade |
| `crates/agent` | Static `musl` Linux binary (`x86_64` & `aarch64`), dual-mode: `daemon` (owns history lock + Unix socket) and `--stdio` (bridges to daemon if running, otherwise standalone live-only) |

### SSH & Agent Design Choices

- **Shell out to system `ssh`** (`-T`, `-o BatchMode=yes`, `ServerAliveInterval=15`, `ServerAliveCountMax=3`) instead of embedding an SSH library, inheriting `~/.ssh/config`, keys, `ProxyJump`, and `ssh-agent`.
- **Read-only remote** for v1 (no remote kill/stop commands).
- **Static `musl` agent** runs across Ubuntu, Debian, Alpine, etc. without glibc version skew.
- **Manual install first**, optional VS Code/Zed-style auto-install/upgrade later via GitHub Releases + SHA-256 verification.

## 4. External Telemetry & Extensibility

- **Built-in OS collectors** stay compiled Rust inside Core.
- **External apps & databases** (custom APIs, Postgres via `postgres_exporter` with `pg_monitor`, Redis via `redis_exporter`, Nginx, Caddy, Node Exporter, etc.) are **HTTP pull-scraped** from `127.0.0.1:<port>/metrics` configured **one file per source** inside `sources.d/<id>.toml`:
  - Root agent: `/etc/whatever-monitor/sources.d/<id>.toml` (`0o700` dir, `0o600` files)
  - Non-root agent & local "My PC": `${XDG_CONFIG_HOME:-$HOME/.config}/whatever-monitor/sources.d/<id>.toml`
  - Each file is parsed independently so a single malformed file never stops other sources; broken files are surfaced in the GUI with a 1-click delete button.
  - The GUI manages sources visually via Protocol v3 RPCs (`ListSources`, `UpsertSource`, `DeleteSource`, `TestSource`) with live in-host test-scraping, optimistic per-file content-hash concurrency, atomic writes, and zero-downtime hot-reload.
  - **SSRF safety:** loopback-only targets (`127.0.0.1`, `localhost`, `[::1]`) are enforced by default; non-loopback targets require explicit `--allow-remote-targets`.
- **Wire format:** Prometheus text exposition format. v1 supports `counter` (core computes rate/sec and handles counter resets), `gauge`, `HELP`, and labels, with series-count guardrails (`max_series <= 500`, `<= 32` sources).
- **UI:** Dedicated **Sources** page (including source-down periods, inline sparklines, Time Travel support, preset picker, and broken-file recovery); declarative, no-code per-service dashboards can build on `preset` later.
- **Expressiveness:** One global board, whose charts can combine this computer and any server. The servers it shows stay connected while it is open, and go to the past with the selected machine.
- **Alerts:** Evaluated in Core (so notifications fire even when the desktop app is closed).

## 5. Execution Roadmap

1. **Slice 1 — Foundation & Minimal Remote Vertical Slice** *(Done)*
   - `Backend` trait + `LocalBackend` + `RemoteBackend`, `crates/protocol`, `crates/agent`, `crates/remote`.
2. **Slice 2 — Full Collectors, 24/7 Daemon & Remote Time Travel** *(Done)*
   - `agent daemon` (Unix socket + always-on `Recorder`) with `--stdio` auto-bridging, full OS collectors, and remote `Timeline` queries.
3. **Slice 3 — Per-File Prometheus Sources (`sources.d/<id>.toml`), Protocol v3 RPCs & Visual Sources Page** *(Done)*
   - Shared `crates/sources` crate (sync zero-tokio loopback HTTP scraper, Prometheus parser, fault-isolated `SourceStore`, hot-reloading `ExternalSourcesCollector`).
   - Protocol v3 granular RPCs (`ListSources`, `UpsertSource`, `DeleteSource`, `TestSource`) with `can_configure_sources` capability flag.
   - Visual `SourcesPage` + `SourceEditorModal` with starter presets, live test-probe on the active host, and broken-file recovery.
4. **Slice 4 — Core-Side Alerts**
   - Evaluate alert rules inside `whatever-monitor-agent`.
5. **Slice 5 — Comfort & Polish**
   - Add declarative UI presets (Postgres, Redis, etc.) based on daily usage.
