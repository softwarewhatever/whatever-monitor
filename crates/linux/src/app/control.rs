//! Acts on all the processes of an app together.

use std::{
    collections::{BTreeMap, HashSet},
    fs, process,
};

use monitor_core::{ControlFailure, FailureCause, ProcessAction, Reach};

use super::units;
use crate::{process::read_stat, process_control::control_process};

/// Acts on an app, given the PID and the start time of each of its processes. Includes those it has
/// started since, and leaves out any that are not the same anymore. Those in `own` are what the user
/// is acting with, so they are never paused.
///
/// Reads files for every process, so do not call it on the UI thread.
pub fn control_app(
    processes: &[(u32, u64)],
    action: ProcessAction,
    own: &HashSet<u32>,
) -> Result<(), ControlFailure> {
    let mut targets = current(processes).map_err(|cause| ControlFailure {
        failed: processes.len(),
        total: processes.len(),
        cause,
    })?;
    if action == ProcessAction::End {
        spare_sandboxes(&mut targets);
    }
    if action == ProcessAction::Pause && !targets.is_empty() {
        targets.retain(|pid, _| !own.contains(pid));
        if targets.is_empty() {
            let cause = "it is this app, which could not resume itself";
            return Err(ControlFailure::of_one(FailureCause::Other(cause.into())));
        }
    }
    // If this app is one of them, the others must not outlive it.
    let mut order: Vec<_> = targets.into_iter().collect();
    order.sort_by_key(|(pid, _)| *pid == process::id());

    let total = order.len();
    let mut failures = order.into_iter().filter_map(|(pid, start_time)| {
        control_process(pid, start_time, Reach::Process, action).err()
    });
    match failures.next() {
        None => Ok(()),
        Some(first) => Err(ControlFailure {
            failed: 1 + failures.count(),
            total,
            cause: first.cause,
        }),
    }
}

/// The start time of every process in the units that `processes` are in, by PID.
fn current(processes: &[(u32, u64)]) -> Result<BTreeMap<u32, u64>, FailureCause> {
    let mut found = BTreeMap::new();
    for &(pid, start_time) in processes {
        if found.contains_key(&pid) || start_of(pid)? != Some(start_time) {
            continue;
        }
        found.insert(pid, start_time);
        let unit = units::of_process(pid)?;
        for other in unit.into_iter().flat_map(|unit| unit.processes) {
            if let Some(start_time) = start_of(other)? {
                found.insert(other, start_time);
            }
        }
    }
    Ok(found)
}

fn start_of(pid: u32) -> Result<Option<u64>, FailureCause> {
    Ok(read_stat(pid)?.map(|stat| stat.start_time))
}

/// Flatpak's sandboxes end by themselves once the app does. If they were asked too, they would go
/// first and take the app with them, before it could save anything.
fn spare_sandboxes(targets: &mut BTreeMap<u32, u64>) {
    let is_sandbox = |pid: &u32| {
        let name = fs::read_to_string(format!("/proc/{pid}/comm"));
        name.is_ok_and(|name| name.trim_end() == "bwrap")
    };
    let others: BTreeMap<_, _> = targets
        .iter()
        .filter(|(pid, _)| !is_sandbox(pid))
        .map(|(pid, start_time)| (*pid, *start_time))
        .collect();
    if !others.is_empty() {
        *targets = others;
    }
}

#[cfg(test)]
mod tests {
    use std::{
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

    /// Only looks: acting on a process of this unit would end the terminal that runs the tests.
    #[test]
    fn leaves_other_processes_with_the_same_pid_alone() {
        let child = Started(Command::new("sleep").arg("60").spawn().unwrap());
        let pid = child.0.id();
        let start_time = start_of(pid).unwrap().unwrap();
        let found = current(&[(pid, start_time)]).unwrap();
        assert_eq!(found.get(&pid), Some(&start_time));

        let other = [(pid, start_time + 1)];
        assert!(current(&other).unwrap().is_empty());
        assert_eq!(
            control_app(&other, ProcessAction::Kill, &HashSet::new()),
            Ok(())
        );
    }

    fn wait_until(mut condition: impl FnMut() -> bool) {
        let start = Instant::now();
        while !condition() {
            assert!(start.elapsed() < Duration::from_secs(5), "took too long");
            sleep(Duration::from_millis(5));
        }
    }

    /// In a unit of its own, or else it would act on whatever runs the tests.
    #[test]
    #[ignore = "needs systemd"]
    fn acts_on_a_whole_unit() {
        let unit = format!("app-monitor\\x2dtest-{}.scope", process::id());
        let script = "sleep 60 & sleep 60 & wait";
        let mut child = Started(
            Command::new("systemd-run")
                .args(["--user", "--scope", "--quiet", "--slice=app.slice"])
                .arg(format!("--unit={unit}"))
                .args(["sh", "-c", script])
                .spawn()
                .unwrap(),
        );
        let pid = child.0.id();
        wait_until(|| {
            let found = units::of_process(pid).unwrap();
            found.is_some_and(|found| found.name == unit && found.processes.len() == 3)
        });
        let processes = units::of_process(pid).unwrap().unwrap().processes;
        assert!(!processes.contains(&process::id()));
        let none = HashSet::new();
        // One is enough to find the others.
        let known = [(pid, start_of(pid).unwrap().unwrap())];
        let states = || -> Vec<_> {
            let states = processes.iter().filter_map(|pid| read_stat(*pid).unwrap());
            states.map(|stat| stat.state).collect()
        };

        control_app(&known, ProcessAction::Pause, &none).unwrap();
        wait_until(|| states() == [ProcessState::Stopped; 3]);
        control_app(&known, ProcessAction::Resume, &none).unwrap();
        wait_until(|| !states().contains(&ProcessState::Stopped));
        control_app(&known, ProcessAction::End, &none).unwrap();
        assert!(!child.0.wait().unwrap().success());
        wait_until(|| states().is_empty());
    }
}
