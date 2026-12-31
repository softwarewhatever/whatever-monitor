mod core;
mod daemon;
mod session;

use std::{
    env,
    io::{self, Write},
    ops::ControlFlow,
    path::PathBuf,
    process::ExitCode,
};

use monitor_linux::Controller;
use session::Access;

fn main() -> ExitCode {
    // Logs always go to stderr so stdout stays strictly binary protocol frames.
    env_logger::init();
    let args: Vec<String> = env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("--version") => {
            println!("whatever-monitor-agent {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        Some("daemon") => {
            let rest = &args[1..];
            let socket = flag_value(rest, "--socket").unwrap_or_else(daemon::default_socket_path);
            let history_dir =
                flag_value(rest, "--history-dir").unwrap_or_else(daemon::default_history_dir);
            let sources_dir = flag_value(rest, "--sources-dir")
                .unwrap_or_else(monitor_sources::default_agent_sources_dir);
            let read_only_config = has_flag(rest, "--read-only-config");
            let allow_remote_targets = has_flag(rest, "--allow-remote-targets");
            let sources = monitor_sources::SourceStore::open(
                sources_dir,
                allow_remote_targets,
                read_only_config,
            );
            if let Err(error) = daemon::run_daemon(&socket, history_dir, sources) {
                eprintln!("whatever-monitor-agent daemon: {error}");
                return ExitCode::FAILURE;
            }
            ExitCode::SUCCESS
        }
        Some("--stdio") => {
            let rest = &args[1..];
            let socket = flag_value(rest, "--socket").unwrap_or_else(daemon::default_socket_path);
            match daemon::try_bridge_stdio(&socket) {
                Ok(true) => return ExitCode::SUCCESS,
                Ok(false) => {
                    log::info!(
                        "no daemon listening on {}; running live-only",
                        socket.display()
                    );
                }
                Err(error) => {
                    log::warn!("could not connect to daemon ({error}); running live-only");
                }
            }
            let sources_dir = flag_value(rest, "--sources-dir")
                .unwrap_or_else(monitor_sources::default_agent_sources_dir);
            let read_only_config = has_flag(rest, "--read-only-config");
            let allow_remote_targets = has_flag(rest, "--allow-remote-targets");
            let sources = monitor_sources::SourceStore::open(
                sources_dir,
                allow_remote_targets,
                read_only_config,
            );
            let core = core::AgentCore::new_with_all_collectors(None, sources);
            if let Err(error) =
                session::serve_stream(core, Access::ReadOnly, io::stdin(), io::stdout())
            {
                eprintln!("whatever-monitor-agent: {error}");
                return ExitCode::FAILURE;
            }
            ExitCode::SUCCESS
        }
        // For the app on this machine, when it runs in a sandbox that hides the machine from it. It
        // ends together with the app, so nothing is installed.
        Some("local") => {
            let rest = &args[1..];
            let history_dir =
                flag_value(rest, "--history-dir").unwrap_or_else(daemon::default_history_dir);
            let sources_dir = flag_value(rest, "--sources-dir")
                .unwrap_or_else(monitor_sources::default_agent_sources_dir);
            let controller = flag_value(rest, "--flatpak-instance")
                .and_then(|id| Some(Controller::of_flatpak(id.to_str()?)))
                .unwrap_or_default();
            let sources = monitor_sources::SourceStore::open(sources_dir, false, false);
            let core = core::AgentCore::new_with_all_collectors(Some(history_dir), sources);
            let access = Access::Owner(controller);
            if let Err(error) = session::serve_stream(core, access, io::stdin(), io::stdout()) {
                eprintln!("whatever-monitor-agent: {error}");
                return ExitCode::FAILURE;
            }
            ExitCode::SUCCESS
        }
        // The colors of each theme and a zero, until the app is gone. Also for a sandboxed app.
        Some("desktop-theme") => {
            let result = monitor_linux::follow_desktop_theme(|colors| {
                let mut out = io::stdout().lock();
                let written = out
                    .write_all(colors.as_bytes())
                    .and_then(|()| out.write_all(&[0]))
                    .and_then(|()| out.flush());
                match written {
                    Ok(()) => ControlFlow::Continue(()),
                    Err(_) => ControlFlow::Break(()),
                }
            });
            if let Err(error) = result {
                eprintln!("there is no desktop theme: {error}");
                return ExitCode::FAILURE;
            }
            ExitCode::SUCCESS
        }
        // The name of the picture, a zero, and the picture itself. Also for a sandboxed app.
        Some("wallpaper") => {
            let picture = monitor_linux::wallpaper()
                .and_then(|path| Some((path.file_name()?.to_owned(), std::fs::read(path).ok()?)));
            let Some((name, picture)) = picture else {
                eprintln!("the wallpaper was not found");
                return ExitCode::FAILURE;
            };
            let mut out = io::stdout().lock();
            let parts = [name.as_encoded_bytes(), &[0], &picture];
            match parts.iter().try_for_each(|part| out.write_all(part)) {
                Ok(()) => ExitCode::SUCCESS,
                Err(_) => ExitCode::FAILURE,
            }
        }
        _ => {
            eprintln!(
                "usage: whatever-monitor-agent [--stdio [--socket PATH] [--sources-dir PATH] [--read-only-config] [--allow-remote-targets] | daemon [--socket PATH] [--history-dir PATH] [--sources-dir PATH] [--read-only-config] [--allow-remote-targets] | local [--history-dir PATH] [--sources-dir PATH] [--flatpak-instance ID] | wallpaper | desktop-theme | --version]"
            );
            ExitCode::from(2)
        }
    }
}

fn flag_value(args: &[String], flag: &str) -> Option<PathBuf> {
    args.windows(2)
        .find(|pair| pair[0] == flag)
        .map(|pair| PathBuf::from(&pair[1]))
}

fn has_flag(args: &[String], flag: &str) -> bool {
    args.iter().any(|arg| arg == flag)
}
