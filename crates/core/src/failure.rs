//! What the collectors were unable to load, so that it can be shown instead of silently missing.

use std::{
    borrow::Cow,
    collections::BTreeMap,
    io,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use crate::{Collector, Recordable};

/// Says what could not be loaded. Every [`Collector`] must implement it.
///
/// The engine asks after each collection and passes the answer to the [`LoadFailureRegister`].
pub trait LoadFailure {
    /// Everything that the latest [`Collector::collect`] wanted and did not get. Empty if it got it
    /// all.
    ///
    /// Leave out what is absent for a good reason, such as the usage before there are two samples,
    /// or a process that has exited.
    fn load_failures(&self) -> Vec<Failure>;
}

/// One thing that could not be loaded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    /// Such as "Temperature".
    pub what: Cow<'static, str>,
    /// Where it was looked for, such as the path of a file.
    pub source: Cow<'static, str>,
    pub cause: FailureCause,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FailureCause {
    /// This machine does not offer it.
    Missing,
    /// This user may not read it.
    Denied,
    /// It is there, but it is not what was expected.
    Malformed,
    /// The machine may offer it, but no collector knows how to read it yet.
    Unsupported,
    /// In the words of the system.
    Other(String),
}

impl From<io::Error> for FailureCause {
    fn from(error: io::Error) -> Self {
        match error.kind() {
            io::ErrorKind::NotFound | io::ErrorKind::Unsupported => Self::Missing,
            io::ErrorKind::PermissionDenied => Self::Denied,
            // Such as text that is not UTF-8.
            io::ErrorKind::InvalidData => Self::Malformed,
            _ => Self::Other(error.to_string()),
        }
    }
}

/// Collects failures while loading.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FailureLog(Vec<Failure>);

impl FailureLog {
    pub fn add(
        &mut self,
        what: impl Into<Cow<'static, str>>,
        source: impl Into<Cow<'static, str>>,
        cause: FailureCause,
    ) {
        self.0.push(Failure {
            what: what.into(),
            source: source.into(),
            cause,
        });
    }

    /// Like [`Result::ok`], but the error is kept here.
    pub fn load<T>(
        &mut self,
        what: impl Into<Cow<'static, str>>,
        source: impl Into<Cow<'static, str>>,
        result: Result<T, FailureCause>,
    ) -> Option<T> {
        result.map_err(|cause| self.add(what, source, cause)).ok()
    }

    pub fn clear(&mut self) {
        self.0.clear();
    }

    pub fn failures(&self) -> &[Failure] {
        &self.0
    }
}

/// The failures of every collector in one place. Clones share the same register.
///
/// It holds the present: a failure goes away once the collector manages to load the thing. Views
/// get it as a [`LoadFailureSnapshot`], which also exists for past moments.
#[derive(Clone, Default)]
pub struct LoadFailureRegister(Arc<Mutex<Reports>>);

/// By [`Recordable::NAME`] of what the collector produces.
type Reports = BTreeMap<&'static str, Vec<Failure>>;

impl LoadFailureRegister {
    fn lock(&self) -> MutexGuard<'_, Reports> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Replaces what the collector reported before.
    pub(crate) fn report(&self, collector: &'static str, failures: Vec<Failure>) {
        self.lock().insert(collector, failures);
    }

    pub fn snapshot(&self) -> LoadFailureSnapshot {
        let reports = self.lock();
        let collectors = reports
            .iter()
            // Reading this register cannot fail.
            .filter(|(name, _)| **name != LoadFailureSnapshot::NAME)
            .map(|(name, failures)| CollectorFailures {
                collector: (*name).into(),
                failures: failures.clone(),
            });
        LoadFailureSnapshot {
            collectors: collectors.collect(),
        }
    }
}

/// What every collector was unable to load, in alphabetical order. One that has not run is missing,
/// since nothing is known about it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LoadFailureSnapshot {
    pub collectors: Vec<CollectorFailures>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CollectorFailures {
    /// The [`Recordable::NAME`] of what it produces, such as "cpu".
    pub collector: Cow<'static, str>,
    /// Empty if it loaded everything.
    pub failures: Vec<Failure>,
}

/// Publishes the [`LoadFailureRegister`] like any other telemetry, so that it is recorded and
/// reaches views in the same way.
pub struct LoadFailureCollector(LoadFailureRegister);

impl LoadFailureCollector {
    pub fn new(register: LoadFailureRegister) -> Self {
        Self(register)
    }
}

impl LoadFailure for LoadFailureCollector {
    fn load_failures(&self) -> Vec<Failure> {
        Vec::new()
    }
}

impl Collector for LoadFailureCollector {
    type Output = LoadFailureSnapshot;

    fn interval(&self) -> Duration {
        Duration::from_secs(1)
    }

    fn collect(&mut self) -> LoadFailureSnapshot {
        self.0.snapshot()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_log_keeps_the_errors() {
        let mut log = FailureLog::default();
        assert_eq!(log.load("Clock", "/clock", Ok(5)), Some(5));
        assert_eq!(log.failures(), []);
        let denied = io::Error::from(io::ErrorKind::PermissionDenied);
        assert_eq!(log.load::<u32>("Fan", "/fan", Err(denied.into())), None);
        let expected = Failure {
            what: "Fan".into(),
            source: "/fan".into(),
            cause: FailureCause::Denied,
        };
        assert_eq!(log.failures(), [expected]);
    }

    #[test]
    fn a_report_replaces_the_one_before() {
        let register = LoadFailureRegister::default();
        let mut log = FailureLog::default();
        log.add("Fan", "/fan", FailureCause::Missing);
        register.report("cpu", log.failures().to_vec());
        register.report(LoadFailureSnapshot::NAME, Vec::new());
        let reported = register.clone().snapshot().collectors;
        assert_eq!(reported.len(), 1, "not its own collector");
        assert_eq!(reported[0].failures, log.failures());

        register.report("cpu", Vec::new());
        assert_eq!(register.snapshot().collectors[0].failures, []);
    }
}
