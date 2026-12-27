//! Does what the user asks of this machine.

use std::{collections::HashSet, fs, path::PathBuf, process};

use monitor_core::{Control, ControlFailure, FailureCause, ProcessAction, process_tree};

use crate::{
    app::control_app,
    docker::{resume_container, run_image, start_container, stop_containers},
    process::{list_pids, read_stat},
    process_control::control_process,
};

/// Acts on this machine for an app, which may be another process than this one.
#[derive(Debug, Clone, Default)]
pub struct Controller {
    /// Has the PID of the first process of the app, if it is not this one.
    app: Option<PathBuf>,
}

impl Controller {
    /// For an app that runs in a Flatpak sandbox, given the ID of that instance. In there it has
    /// other PIDs than here.
    pub fn of_flatpak(instance: &str) -> Self {
        // SAFETY: it only returns a number.
        let user = unsafe { libc::getuid() };
        let folder = std::env::var_os("XDG_RUNTIME_DIR")
            .map_or_else(|| PathBuf::from(format!("/run/user/{user}")), PathBuf::from);
        Self {
            app: Some(folder.join(".flatpak").join(instance).join("pid")),
        }
    }

    /// Reads files for every process or waits for a service, so do not call it on the UI thread.
    pub fn control(&self, control: &Control) -> Result<(), ControlFailure> {
        match control {
            Control::Process {
                pid,
                start_time,
                reach,
                action,
            } => {
                if *action == ProcessAction::Pause && self.app_processes().contains(pid) {
                    let cause = "it is this app, which could not resume itself";
                    return Err(ControlFailure::of_one(FailureCause::Other(cause.into())));
                }
                control_process(*pid, *start_time, *reach, *action)
            }
            Control::App { processes, action } => {
                let own = match action {
                    ProcessAction::Pause => self.app_processes(),
                    _ => HashSet::new(),
                };
                control_app(processes, *action, &own)
            }
            Control::StartContainer(id) => start_container(id),
            Control::ResumeContainer(id) => resume_container(id),
            Control::StopContainers(ids) => stop_containers(ids),
            Control::RunImage(reference) => run_image(reference),
        }
    }

    /// The processes that must go on for the app to work, as far as they are known.
    fn app_processes(&self) -> HashSet<u32> {
        let mut own = HashSet::from([process::id()]);
        let first = self.app.as_ref().and_then(|file| {
            let text = fs::read_to_string(file).ok()?;
            text.trim().parse().ok()
        });
        if let Some(first) = first {
            let parents: Vec<_> = list_pids()
                .into_iter()
                .flatten()
                .filter_map(|pid| Some((pid, read_stat(pid).ok()??.parent)))
                .collect();
            own.extend(process_tree(first, parents));
        }
        own
    }
}

#[cfg(test)]
mod tests {
    use std::process::{Child, Command};

    use monitor_core::{ProcessState, Reach};

    use super::*;

    /// Ends the process even if the test fails.
    struct Started(Child);

    impl Drop for Started {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    #[test]
    fn does_not_pause_the_app_it_acts_for() {
        let app = Started(Command::new("sleep").arg("60").spawn().unwrap());
        let pid = app.0.id();
        let start_time = read_stat(pid).unwrap().unwrap().start_time;
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("pid");
        fs::write(&file, format!("{pid}\n")).unwrap();
        let controller = Controller { app: Some(file) };

        let pause = Control::Process {
            pid,
            start_time,
            reach: Reach::Process,
            action: ProcessAction::Pause,
        };
        let failure = controller.control(&pause).unwrap_err();
        assert!(matches!(failure.cause, FailureCause::Other(_)));
        let state = read_stat(pid).unwrap().unwrap().state;
        assert_ne!(state, ProcessState::Stopped);

        // Anything else may happen to it.
        let kill = Control::Process {
            pid,
            start_time,
            reach: Reach::Process,
            action: ProcessAction::Kill,
        };
        controller.control(&kill).unwrap();
    }
}
