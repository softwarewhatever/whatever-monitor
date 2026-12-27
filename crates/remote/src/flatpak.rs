//! Reaching the machine from inside a Flatpak sandbox, which hides its processes, its control groups
//! and most of its files.

use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
    sync::OnceLock,
};

/// Flatpak puts it in every sandbox.
const INFO: &str = "/.flatpak-info";
/// What the host's own session may know better, but the sandbox was started with.
const PASSED_ON: [&str; 4] = [
    "XDG_CURRENT_DESKTOP",
    "XDG_SESSION_TYPE",
    "DOCKER_HOST",
    "RUST_LOG",
];

/// The sandbox that this app runs in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Flatpak {
    /// Tells it from other sandboxes of the same app.
    instance: String,
    /// Where the host has what is `/app` in here.
    app_folder: PathBuf,
}

impl Flatpak {
    /// `None` if the app does not run in one.
    pub fn current() -> Option<&'static Self> {
        static CURRENT: OnceLock<Option<Flatpak>> = OnceLock::new();
        CURRENT
            .get_or_init(|| Self::parse(&fs::read_to_string(INFO).ok()?))
            .as_ref()
    }

    fn parse(info: &str) -> Option<Self> {
        let value = |name: &str| {
            info.lines()
                .skip_while(|line| line.trim() != "[Instance]")
                .skip(1)
                .take_while(|line| !line.starts_with('['))
                .find_map(|line| line.strip_prefix(name)?.strip_prefix('='))
        };
        Some(Self {
            instance: value("instance-id")?.to_owned(),
            app_folder: value("app-path")?.into(),
        })
    }

    /// Runs `program` outside the sandbox. It ends when this app does.
    fn on_host(&self, program: impl AsRef<Path>) -> Command {
        let mut command = Command::new("flatpak-spawn");
        // The current folder may not exist out there.
        command.args(["--host", "--watch-bus", "--directory=/"]);
        for name in PASSED_ON {
            if let Ok(value) = env::var(name) {
                command.arg(format!("--env={name}={value}"));
            }
        }
        command.arg(program.as_ref());
        command
    }

    /// The agent that comes with the app, outside the sandbox. It is static, so it runs on any host.
    pub fn agent(&self) -> Command {
        let name = format!(
            "whatever-monitor-agent-{}-unknown-linux-musl",
            env::consts::ARCH
        );
        self.on_host(self.app_folder.join("bin").join(name))
    }

    /// The agent, to stand in for this app on the machine.
    pub fn local_agent(&self, history_dir: &Path, sources_dir: &Path) -> Command {
        let mut command = self.agent();
        command
            .arg("local")
            .arg("--history-dir")
            .arg(history_dir)
            .arg("--sources-dir")
            .arg(sources_dir)
            .args(["--flatpak-instance", &self.instance]);
        command
    }
}

/// Runs a program of the machine, also from inside a sandbox: only out there are the settings and the
/// keys of the user.
pub(crate) fn host_command(program: &str) -> Command {
    match Flatpak::current() {
        Some(flatpak) => flatpak.on_host(program),
        None => Command::new(program),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXAMPLE: &str = "[Application]
name=io.github.softwarewhatever.whatever-monitor
runtime=runtime/org.freedesktop.Platform/x86_64/26.08

[Instance]
instance-id=1234567
instance-path=/home/me/.var/app/io.github.softwarewhatever.whatever-monitor
app-path=/var/lib/flatpak/app/x/x86_64/stable/abc/files
runtime-path=/var/lib/flatpak/runtime/y

[Context]
shared=ipc;
";

    #[test]
    fn finds_the_agent_outside_the_sandbox() {
        let flatpak = Flatpak::parse(EXAMPLE).unwrap();
        assert_eq!(flatpak.instance, "1234567");
        let command = flatpak.local_agent(Path::new("/h"), Path::new("/s"));
        assert_eq!(command.get_program(), "flatpak-spawn");
        let arguments: Vec<_> = command.get_args().filter_map(|it| it.to_str()).collect();
        assert!(arguments.contains(&"--host"));
        let agent = arguments
            .iter()
            .position(|it| it.starts_with("/var/lib/flatpak/app/x/x86_64/stable/abc/files/bin/"))
            .unwrap();
        assert_eq!(
            arguments[agent + 1..],
            [
                "local",
                "--history-dir",
                "/h",
                "--sources-dir",
                "/s",
                "--flatpak-instance",
                "1234567"
            ]
        );
    }

    #[test]
    fn a_strange_file_is_not_a_sandbox() {
        assert_eq!(Flatpak::parse(""), None);
        assert_eq!(
            Flatpak::parse("[Context]\ninstance-id=1\napp-path=/x"),
            None
        );
    }
}
