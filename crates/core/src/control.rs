//! What can be asked of a machine, and how that may fail. Each platform does it in its own way.

use std::sync::Arc;

use crate::FailureCause;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcessAction {
    /// Asks it to close, which it may do in its own time or refuse.
    End,
    /// Ends it at once. It cannot save anything.
    Kill,
    Pause,
    Resume,
}

/// Whom an action is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reach {
    Process,
    /// Also everything it started, directly or not.
    Tree,
}

/// Something to do on the machine that a list is of.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Control {
    Process {
        pid: u32,
        start_time: u64,
        reach: Reach,
        action: ProcessAction,
    },
    /// All the processes of an app together, each by its PID and start time.
    App {
        processes: Vec<(u32, u64)>,
        action: ProcessAction,
    },
    StartContainer(Arc<str>),
    ResumeContainer(Arc<str>),
    StopContainers(Vec<Arc<str>>),
    /// In a new container.
    RunImage(Arc<str>),
}

/// Some or all of what it was for was left as it was.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ControlFailure {
    pub failed: usize,
    pub total: usize,
    /// Of the first one.
    pub cause: FailureCause,
}

impl ControlFailure {
    /// Of something that is only one, or was not even tried.
    pub fn of_one(cause: FailureCause) -> Self {
        Self {
            failed: 1,
            total: 1,
            cause,
        }
    }
}
