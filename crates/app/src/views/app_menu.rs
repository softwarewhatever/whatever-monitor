//! What can be done to a whole app.

use std::sync::Arc;

use gpui::{ElementId, SharedString};
use monitor_core::{AppInfo, AppListSnapshot, Control, LiveApp, ProcessAction};

use super::control_menu::{Command, ControlMenu, Controlled, infinitive, verb};
use crate::{config::AppConfig, format, platform::own_pid};

pub type AppMenu = ControlMenu<AppInfo>;

impl Controlled for AppInfo {
    type List = AppListSnapshot;
    /// Its ID.
    type Key = Arc<str>;
    const KIND: &'static str = "app";

    fn is_enabled(config: &AppConfig) -> bool {
        config.apps.controls
    }

    fn all(list: &AppListSnapshot) -> &[Self] {
        &list.apps
    }

    fn key(&self) -> Option<Arc<str>> {
        self.live.as_ref().map(|_| self.id.clone())
    }

    fn element_id(&self) -> ElementId {
        SharedString::from(format!("app-{}", self.id)).into()
    }

    fn name(&self) -> SharedString {
        SharedString::from(&*self.name)
    }

    fn summary(&self) -> SharedString {
        format::count(self.processes, "process", "processes")
    }

    fn commands(&self, _: &AppListSnapshot) -> Vec<Command> {
        let Some(live) = self.live.as_ref() else {
            return Vec::new();
        };
        let command = |action: ProcessAction| {
            Command {
                look: action.into(),
                verb: infinitive(action),
                parts: "processes",
                label: verb(action).into(),
                explanation: explain(action),
                // It affects every window, and in a terminal everything that runs there.
                confirms: action != ProcessAction::Resume,
                starts_group: false,
                control: Control::App {
                    processes: live.processes.to_vec(),
                    action,
                },
            }
        };
        available(live).into_iter().map(command).collect()
    }
}

fn available(live: &LiveApp) -> Vec<ProcessAction> {
    use ProcessAction::*;
    let is_own = live
        .processes
        .iter()
        .any(|(pid, _)| Some(*pid) == own_pid());
    if live.processes.is_empty() {
        Vec::new()
    } else if live.paused {
        vec![Resume, End, Kill]
    } else if is_own {
        // Nobody would be left to resume the terminal that this app was started from.
        vec![End, Kill]
    } else {
        vec![Pause, End, Kill]
    }
}

fn explain(action: ProcessAction) -> &'static str {
    match action {
        ProcessAction::End => "Asks all of it to close",
        ProcessAction::Kill => "At once, without saving",
        ProcessAction::Pause => "Freezes it until resumed",
        ProcessAction::Resume => "Lets it continue",
    }
}

#[cfg(test)]
mod tests {
    use std::process;

    use ProcessAction::*;

    use super::*;

    #[test]
    fn offers_what_makes_sense_for_the_app() {
        let other = process::id() + 1;
        let actions = |processes: &[u32], paused| {
            available(&LiveApp {
                processes: processes.iter().map(|pid| (*pid, 1)).collect(),
                paused,
            })
        };
        assert_eq!(actions(&[other], false), [Pause, End, Kill]);
        assert_eq!(actions(&[other], true), [Resume, End, Kill]);
        assert_eq!(actions(&[other, process::id()], false), [End, Kill]);
        assert!(actions(&[], false).is_empty());
    }
}
