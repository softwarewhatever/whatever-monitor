//! What can be done to a process.

use gpui::{ElementId, SharedString};
use monitor_core::{
    Control, ProcessAction, ProcessInfo, ProcessListSnapshot, ProcessState, Reach, process_tree,
};

use super::control_menu::{Command, ControlMenu, Controlled, infinitive, verb};
use crate::{config::AppConfig, platform::own_pid};

pub type ProcessMenu = ControlMenu<ProcessInfo>;

impl Controlled for ProcessInfo {
    type List = ProcessListSnapshot;
    /// The PID and the start time.
    type Key = (u32, u64);
    const KIND: &'static str = "process";

    fn is_enabled(config: &AppConfig) -> bool {
        config.processes.controls
    }

    fn all(list: &ProcessListSnapshot) -> &[Self] {
        &list.processes
    }

    fn key(&self) -> Option<(u32, u64)> {
        Some((self.pid, self.live?.start_time))
    }

    fn element_id(&self) -> ElementId {
        ("process", self.pid as usize).into()
    }

    fn name(&self) -> SharedString {
        SharedString::from(&*self.name)
    }

    fn summary(&self) -> SharedString {
        format!("PID {}", self.pid).into()
    }

    fn commands(&self, list: &ProcessListSnapshot) -> Vec<Command> {
        let Some((pid, start_time)) = self.key() else {
            return Vec::new();
        };
        let parents = list
            .processes
            .iter()
            .filter_map(|process| Some((process.pid, process.parent?)));
        let tree_size = process_tree(pid, parents).len();
        available(self, tree_size)
            .into_iter()
            .map(|(action, reach)| {
                Command {
                    look: action.into(),
                    verb: infinitive(action),
                    parts: "processes",
                    label: label(action, reach, tree_size).into(),
                    explanation: explain(action, reach),
                    // Pausing the desktop itself would leave no way to resume it.
                    confirms: !matches!(
                        (action, reach),
                        (ProcessAction::Resume, _) | (ProcessAction::End, Reach::Process)
                    ),
                    starts_group: (action, reach) == (ProcessAction::End, Reach::Tree),
                    control: Control::Process {
                        pid,
                        start_time,
                        reach,
                        action,
                    },
                }
            })
            .collect()
    }
}

/// `tree_size` counts the process itself.
fn available(process: &ProcessInfo, tree_size: usize) -> Vec<(ProcessAction, Reach)> {
    use ProcessAction::*;
    let one = |action| (action, Reach::Process);
    let tree = |action| (action, Reach::Tree);
    let mut commands = match process.state {
        ProcessState::Zombie => Vec::new(),
        ProcessState::Stopped => vec![one(Resume), one(End), one(Kill)],
        // This app could not resume itself.
        _ if Some(process.pid) == own_pid() => vec![one(End), one(Kill)],
        _ => vec![one(Pause), one(End), one(Kill)],
    };
    if tree_size > 1 {
        commands.extend([tree(End), tree(Kill)]);
    }
    commands
}

fn label(action: ProcessAction, reach: Reach, tree_size: usize) -> String {
    let verb = verb(action);
    match reach {
        Reach::Process => verb.to_owned(),
        Reach::Tree => format!("{verb} tree ({tree_size})"),
    }
}

fn explain(action: ProcessAction, reach: Reach) -> &'static str {
    match (action, reach) {
        (ProcessAction::End, Reach::Process) => "Asks it to close",
        (ProcessAction::End, Reach::Tree) => "Also asks what it started",
        (ProcessAction::Kill, Reach::Process) => "At once, without saving",
        (ProcessAction::Kill, Reach::Tree) => "Also what it started, at once",
        (ProcessAction::Pause, _) => "Freezes it until resumed",
        (ProcessAction::Resume, _) => "Lets it continue",
    }
}

#[cfg(test)]
mod tests {
    use std::process;

    use super::*;

    fn labels(pid: u32, state: ProcessState, tree_size: usize) -> Vec<String> {
        let process = ProcessInfo {
            pid,
            name: "test".into(),
            parent: None,
            cpu: None,
            rss_bytes: 0,
            own_bytes: None,
            state,
            live: None,
        };
        let commands = available(&process, tree_size);
        let label = |(action, reach)| label(action, reach, tree_size);
        commands.into_iter().map(label).collect()
    }

    #[test]
    fn offers_what_makes_sense_for_the_process() {
        let other = process::id() + 1;
        assert_eq!(
            labels(other, ProcessState::Sleeping, 1),
            ["Pause", "End", "Kill"]
        );
        assert_eq!(
            labels(other, ProcessState::Stopped, 3),
            ["Resume", "End", "Kill", "End tree (3)", "Kill tree (3)"]
        );
        assert_eq!(
            labels(process::id(), ProcessState::Running, 1),
            ["End", "Kill"]
        );
        assert!(labels(other, ProcessState::Zombie, 1).is_empty());
    }
}
