//! Acts on running processes: ends, pauses and resumes them.

use std::{
    fs::File,
    io,
    os::fd::{AsRawFd, FromRawFd, OwnedFd},
    process, ptr,
};

use libc::c_int;
use monitor_core::{FailureCause, process_tree};

use crate::process::{list_pids, read_stat};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcessAction {
    /// Asks it to close, which it may do in its own time or refuse.
    End,
    /// Ends it at once. It cannot save anything.
    Kill,
    Pause,
    Resume,
}

impl ProcessAction {
    fn signals(self) -> &'static [c_int] {
        match self {
            // While paused, it would not notice that it was asked.
            Self::End => &[libc::SIGTERM, libc::SIGCONT],
            Self::Kill => &[libc::SIGKILL],
            Self::Pause => &[libc::SIGSTOP],
            Self::Resume => &[libc::SIGCONT],
        }
    }
}

/// Whom an action is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reach {
    Process,
    /// Also everything it started, directly or not.
    Tree,
}

/// Some or all of the processes were left as they were.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ControlFailure {
    pub failed: usize,
    pub total: usize,
    /// Of the first one.
    pub cause: FailureCause,
}

/// Acts on the process with this PID, but only if it is still the one that started at `start_time`.
/// One that has exited meanwhile is not a failure.
///
/// Reads all of `/proc` for a tree, so do not call it on the UI thread.
pub fn control_process(
    pid: u32,
    start_time: u64,
    reach: Reach,
    action: ProcessAction,
) -> Result<(), ControlFailure> {
    let mut targets = match reach {
        Reach::Process => vec![(pid, start_time)],
        // As it is now: it may have started more since the last snapshot.
        Reach::Tree => find_tree(pid, start_time).map_err(|cause| ControlFailure {
            failed: 1,
            total: 1,
            cause,
        })?,
    };
    // If this app is in the tree, the others must not outlive it.
    targets.sort_by_key(|(pid, _)| *pid == process::id());

    let total = targets.len();
    let mut causes = targets
        .into_iter()
        .filter_map(|(pid, start_time)| send(pid, start_time, action.signals()).err());
    match causes.next() {
        None => Ok(()),
        Some(cause) => Err(ControlFailure {
            failed: 1 + causes.count(),
            total,
            cause: cause.into(),
        }),
    }
}

/// The PIDs and start times of a process and its descendants. Parents come first, so that they do
/// not replace a child that was ended. Empty if the process has exited.
fn find_tree(root: u32, start_time: u64) -> Result<Vec<(u32, u64)>, FailureCause> {
    let running: Vec<_> = list_pids()?
        .filter_map(|pid| Some((pid, read_stat(pid).ok()??)))
        .collect();
    let start_of = |pid| {
        let (_, stat) = running.iter().find(|(other, _)| *other == pid)?;
        Some(stat.start_time)
    };
    if start_of(root) != Some(start_time) {
        return Ok(Vec::new());
    }
    let parents = running.iter().map(|(pid, stat)| (*pid, stat.parent));
    let tree = process_tree(root, parents);
    Ok(tree
        .into_iter()
        .filter_map(|pid| Some((pid, start_of(pid)?)))
        .collect())
}

fn send(pid: u32, start_time: u64, signals: &[c_int]) -> io::Result<()> {
    let result = open(pid).and_then(|process| {
        // Checked after opening it: from then on, `process` cannot become another one, even if its
        // PID does.
        let is_same = read_stat(pid)
            .map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?
            .is_some_and(|stat| stat.start_time == start_time);
        if is_same {
            signals
                .iter()
                .try_for_each(|signal| send_one(&process, *signal))?;
        }
        Ok(())
    });
    match result {
        Err(error) if error.raw_os_error() == Some(libc::ESRCH) => Ok(()),
        result => result,
    }
}

/// A handle that keeps meaning the same process, unlike its PID.
fn open(pid: u32) -> io::Result<File> {
    // SAFETY: it takes two integers and no pointers.
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid as libc::pid_t, 0 as c_int) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the kernel just returned this descriptor, and nothing else has it.
    Ok(unsafe { OwnedFd::from_raw_fd(fd as c_int) }.into())
}

fn send_one(process: &File, signal: c_int) -> io::Result<()> {
    // SAFETY: the descriptor is open, and the kernel accepts null for the optional information.
    let result = unsafe {
        libc::syscall(
            libc::SYS_pidfd_send_signal,
            process.as_raw_fd(),
            signal,
            ptr::null::<libc::siginfo_t>(),
            0 as c_int,
        )
    };
    if result < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::{
        os::unix::process::ExitStatusExt,
        process::{Child, Command},
        thread::sleep,
        time::{Duration, Instant},
    };

    use monitor_core::ProcessState;

    use super::*;

    /// Ends the process even if the test fails.
    struct Started(Child);

    impl Drop for Started {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    impl Started {
        fn new(program: &str, arguments: &[&str]) -> Self {
            Self(Command::new(program).args(arguments).spawn().unwrap())
        }

        fn control(&self, reach: Reach, action: ProcessAction) {
            let pid = self.0.id();
            let start_time = read_stat(pid).unwrap().unwrap().start_time;
            control_process(pid, start_time, reach, action).unwrap();
        }

        fn wait_until_paused(&self, paused: bool) {
            wait_until(|| {
                let stat = read_stat(self.0.id()).unwrap().unwrap();
                (stat.state == ProcessState::Stopped) == paused
            });
        }
    }

    fn wait_until(mut condition: impl FnMut() -> bool) {
        let start = Instant::now();
        while !condition() {
            assert!(start.elapsed() < Duration::from_secs(5), "took too long");
            sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn pauses_resumes_and_ends() {
        let mut child = Started::new("sleep", &["60"]);
        child.control(Reach::Process, ProcessAction::Pause);
        child.wait_until_paused(true);
        child.control(Reach::Process, ProcessAction::Resume);
        child.wait_until_paused(false);

        // One that is paused must also end.
        child.control(Reach::Process, ProcessAction::Pause);
        child.wait_until_paused(true);
        child.control(Reach::Process, ProcessAction::End);
        assert_eq!(child.0.wait().unwrap().signal(), Some(libc::SIGTERM));
    }

    #[test]
    fn leaves_another_process_with_the_same_pid_alone() {
        let mut child = Started::new("sleep", &["60"]);
        let pid = child.0.id();
        let start_time = read_stat(pid).unwrap().unwrap().start_time;
        for reach in [Reach::Process, Reach::Tree] {
            let result = control_process(pid, start_time + 1, reach, ProcessAction::Kill);
            assert_eq!(result, Ok(()));
        }
        sleep(Duration::from_millis(50));
        assert!(child.0.try_wait().unwrap().is_none(), "it still runs");

        child.0.kill().unwrap();
        child.0.wait().unwrap();
        let result = control_process(pid, start_time, Reach::Process, ProcessAction::Kill);
        assert_eq!(result, Ok(()), "it has exited");
    }

    #[test]
    fn kills_a_whole_tree() {
        let mut shell = Started::new("sh", &["-c", "sh -c 'sleep 60 & wait' & wait"]);
        let pid = shell.0.id();
        let start_time = read_stat(pid).unwrap().unwrap().start_time;
        let mut tree = Vec::new();
        wait_until(|| {
            tree = find_tree(pid, start_time).unwrap();
            tree.len() == 3
        });
        assert_eq!(tree[0], (pid, start_time));

        shell.control(Reach::Tree, ProcessAction::Kill);
        assert_eq!(shell.0.wait().unwrap().signal(), Some(libc::SIGKILL));
        for (pid, start_time) in tree {
            wait_until(|| {
                read_stat(pid).unwrap().is_none_or(|stat| {
                    stat.start_time != start_time || stat.state == ProcessState::Zombie
                })
            });
        }
    }

    #[test]
    fn says_what_is_not_permitted() {
        // SAFETY: it only returns a number.
        if unsafe { libc::geteuid() } == 0 {
            return;
        }
        let start_time = read_stat(1).unwrap().unwrap().start_time;
        // Harmless even if it were permitted.
        let result = control_process(1, start_time, Reach::Process, ProcessAction::Resume);
        let cause = FailureCause::Denied;
        let expected = ControlFailure {
            failed: 1,
            total: 1,
            cause,
        };
        assert_eq!(result, Err(expected));
    }
}
