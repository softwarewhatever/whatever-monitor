//! Whether vnStat is there and counting.

use std::{
    fs,
    path::{Path, PathBuf},
};

use monitor_core::KeeperStatus;

use super::find_in_path;

const PROGRAM: &str = "vnstat";
/// The part of it that counts. It has to run all the time.
const DAEMON: &str = "vnstatd";

/// The status of vnStat, which has no way to ask for it.
pub(super) struct KeeperStatusAdapter {
    pub is_installed: bool,
    pub is_daemon_running: bool,
}

impl KeeperStatusAdapter {
    pub fn status(&self) -> KeeperStatus {
        match (self.is_installed, self.is_daemon_running) {
            // What it counts could not be read.
            (false, _) => KeeperStatus::NotInstalled,
            (true, false) => KeeperStatus::Stopped,
            (true, true) => KeeperStatus::Running,
        }
    }
}

pub(super) fn find_program() -> Option<PathBuf> {
    find_in_path(PROGRAM)
}

/// Looks for the process and does not ask systemd, which not every machine has.
pub(super) fn is_daemon_running(proc: &Path) -> bool {
    let entries = fs::read_dir(proc).into_iter().flatten().flatten();
    let mut processes = entries.filter(|entry| {
        let name = entry.file_name();
        name.as_encoded_bytes().iter().all(u8::is_ascii_digit)
    });
    processes.any(|process| {
        // It may be gone already.
        let name = fs::read_to_string(process.path().join("comm"));
        name.is_ok_and(|name| name.trim_end() == DAEMON)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sysfs::testing::write;

    #[test]
    fn it_has_to_be_installed_and_run() {
        let status = |is_installed, is_daemon_running| {
            KeeperStatusAdapter {
                is_installed,
                is_daemon_running,
            }
            .status()
        };
        assert_eq!(status(false, false), KeeperStatus::NotInstalled);
        assert_eq!(status(false, true), KeeperStatus::NotInstalled);
        assert_eq!(status(true, false), KeeperStatus::Stopped);
        assert_eq!(status(true, true), KeeperStatus::Running);
    }

    #[test]
    fn finds_the_daemon_among_the_processes() {
        let proc = tempfile::tempdir().unwrap();
        write(
            proc.path(),
            &[("1/comm", "systemd\n"), ("self/comm", "vnstatd\n")],
        );
        assert!(!is_daemon_running(proc.path()));
        write(proc.path(), &[("20/comm", "vnstat\n")]);
        assert!(!is_daemon_running(proc.path()));
        write(proc.path(), &[("21/comm", "vnstatd\n")]);
        assert!(is_daemon_running(proc.path()));
    }
}
