//! Finds out whether Docker is installed and running, without starting it.

use std::{
    env, fs,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

use crate::process::list_pids;

/// Where the service of the whole system listens.
const SYSTEM_SOCKET: &str = "/run/docker.sock";
const DAEMON: &str = "dockerd";
/// Says where Docker is, if it is not in one of the usual places.
pub(super) const HOST: &str = "DOCKER_HOST";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Docker {
    NotInstalled,
    NotRunning,
    /// It should answer at this socket.
    At(PathBuf),
    /// The user chose one that is not reached through a socket, such as on another machine.
    Elsewhere(String),
}

#[derive(Default)]
pub(super) struct Locator {
    /// The PID of the system's daemon, so that it is not searched for each time.
    daemon: Option<u32>,
}

impl Locator {
    pub(super) fn locate(&mut self) -> Docker {
        let sockets = match env::var(HOST).ok().filter(|host| !host.is_empty()) {
            Some(host) => match host.strip_prefix("unix://") {
                Some(path) => vec![path.into()],
                None => return Docker::Elsewhere(host),
            },
            None => usual_sockets(),
        };
        locate(&sockets, &programs(), || self.is_system_daemon_running())
    }

    fn is_system_daemon_running(&mut self) -> bool {
        self.daemon = self
            .daemon
            .filter(|pid| is_system_daemon(*pid))
            .or_else(|| {
                let mut pids = list_pids().ok()?;
                pids.find(|pid| is_system_daemon(*pid))
            });
        self.daemon.is_some()
    }
}

/// `is_daemon_running` is only asked about the daemon of the system. Often systemd listens in its
/// place and starts it on the first connection, which only looking must not do.
fn locate(
    sockets: &[PathBuf],
    programs: &[PathBuf],
    mut is_daemon_running: impl FnMut() -> bool,
) -> Docker {
    let mut is_installed = programs.iter().any(|program| program.exists());
    for socket in sockets {
        // Such as from `/var/run`, or if there is none, an error.
        let Ok(socket) = fs::canonicalize(socket) else {
            continue;
        };
        // Podman can take the place of Docker. It has no daemon, so connecting would start it.
        if socket.ends_with("podman.sock") {
            continue;
        }
        is_installed = true;
        if socket != Path::new(SYSTEM_SOCKET) || is_daemon_running() {
            return Docker::At(socket);
        }
    }
    match is_installed {
        true => Docker::NotRunning,
        false => Docker::NotInstalled,
    }
}

/// Of the system, of the user alone, and of Docker Desktop.
fn usual_sockets() -> Vec<PathBuf> {
    let own = env::var_os("XDG_RUNTIME_DIR").map(|dir| Path::new(&dir).join("docker.sock"));
    let desktop = env::home_dir().map(|home| home.join(".docker/desktop/docker.sock"));
    let sockets = [Some(SYSTEM_SOCKET.into()), own, desktop];
    sockets.into_iter().flatten().collect()
}

/// Any of these is there if Docker is installed. Not its command line, which can be installed alone,
/// and which Podman also imitates.
fn programs() -> Vec<PathBuf> {
    // The desktop may have started this app with fewer folders than a terminal has.
    let usual = ["/usr/bin", "/usr/sbin", "/usr/local/bin", "/snap/bin"].map(PathBuf::from);
    let own = env::home_dir().map(|home| home.join("bin"));
    let path = env::var_os("PATH").unwrap_or_default();
    env::split_paths(&path)
        .chain(usual)
        .chain(own)
        .map(|folder| folder.join(DAEMON))
        .chain(["/opt/docker-desktop".into()])
        .collect()
}

fn is_system_daemon(pid: u32) -> bool {
    let folder = PathBuf::from(format!("/proc/{pid}"));
    let name = fs::read_to_string(folder.join("comm"));
    name.is_ok_and(|name| name.trim_end() == DAEMON)
        // One of a user alone does not listen at the system's socket.
        && fs::metadata(folder).is_ok_and(|folder| folder.uid() == 0)
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;

    use super::*;
    use crate::sysfs::testing::write;

    #[test]
    fn tells_what_is_installed_from_what_runs() {
        let folder = tempfile::tempdir().unwrap();
        let path = |name: &str| fs::canonicalize(folder.path()).unwrap().join(name);
        let never = || panic!("only for the daemon of the system");
        let (sockets, programs) = ([path("a.sock"), path("b.sock")], [path("dockerd")]);
        assert_eq!(locate(&sockets, &programs, never), Docker::NotInstalled);

        write(folder.path(), &[("dockerd", "")]);
        assert_eq!(locate(&sockets, &programs, never), Docker::NotRunning);
        write(folder.path(), &[("b.sock", "")]);
        let found = Docker::At(path("b.sock"));
        assert_eq!(locate(&sockets, &programs, never), found);
        assert_eq!(locate(&sockets, &[], never), found);
    }

    #[test]
    fn podman_is_not_docker() {
        let folder = tempfile::tempdir().unwrap();
        write(folder.path(), &[("podman.sock", "")]);
        let socket = folder.path().join("docker.sock");
        symlink(folder.path().join("podman.sock"), &socket).unwrap();
        let found = locate(&[socket], &[], || panic!("it is not Docker"));
        assert_eq!(found, Docker::NotInstalled);
    }

    /// Whichever this machine has: it must not matter whether the socket is there.
    #[test]
    fn never_connects_to_a_daemon_that_does_not_run() {
        let found = locate(&[SYSTEM_SOCKET.into()], &["/".into()], || false);
        assert_eq!(found, Docker::NotRunning);
    }
}
