use std::{
    sync::mpsc::{Receiver, TryRecvError, channel},
    thread,
    time::{Duration, Instant},
};

use monitor_core::FailureCause;

/// Asks something that may never answer, such as a folder of a machine that was turned off. A thread
/// waits for each answer, so the collector does not have to.
pub(super) struct Probe<T> {
    asked: Option<Instant>,
    waiting: Option<Receiver<Result<T, FailureCause>>>,
    latest: Option<Result<T, FailureCause>>,
}

impl<T> Default for Probe<T> {
    fn default() -> Self {
        Self {
            asked: None,
            waiting: None,
            latest: None,
        }
    }
}

impl<T: Clone + Send + 'static> Probe<T> {
    /// Between two questions.
    const INTERVAL: Duration = Duration::from_secs(10);
    /// After it, the last answer is no longer true. It keeps waiting, and never asks twice at once.
    const TIMEOUT: Duration = Duration::from_secs(5);

    /// The latest answer. `None` until there is one.
    pub(super) fn poll(
        &mut self,
        now: Instant,
        ask: impl FnOnce() -> Result<T, FailureCause> + Send + 'static,
    ) -> Option<Result<T, FailureCause>> {
        let is_past = |time: Option<Instant>, duration| {
            time.is_none_or(|time| now.duration_since(time) >= duration)
        };
        if let Some(waiting) = &self.waiting {
            match waiting.try_recv() {
                Ok(answer) => {
                    self.latest = Some(answer);
                    self.waiting = None;
                }
                Err(TryRecvError::Empty) if is_past(self.asked, Self::TIMEOUT) => {
                    let cause = "It does not answer".to_owned();
                    self.latest = Some(Err(FailureCause::Other(cause)));
                }
                Err(TryRecvError::Empty) => {}
                // It panicked, which was reported then.
                Err(TryRecvError::Disconnected) => self.waiting = None,
            }
        }
        if self.waiting.is_none() && is_past(self.asked, Self::INTERVAL) {
            let (answer, waiting) = channel();
            let thread = thread::Builder::new().name("probe".to_owned());
            // Fails to send only if nobody wants to know any more.
            let spawned = thread.spawn(move || drop(answer.send(ask())));
            self.asked = Some(now);
            match spawned {
                Ok(_) => self.waiting = Some(waiting),
                Err(error) => self.latest = Some(Err(error.into())),
            }
        }
        self.latest.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_does_not_answer_holds_nothing_up() {
        let start = Instant::now();
        let after = |seconds| start + Duration::from_secs(seconds);
        let mut probe = Probe::<u32>::default();
        let (answer, question) = channel();
        let ask = move || Ok(question.recv().unwrap());
        assert_eq!(probe.poll(start, ask), None);
        let unexpected = || panic!("asked twice at once");
        assert_eq!(probe.poll(after(1), unexpected), None, "no failure yet");
        let failure = probe.poll(after(20), unexpected);
        assert!(matches!(failure, Some(Err(FailureCause::Other(_)))));

        answer.send(5).unwrap();
        while probe.poll(after(20), || Ok(6)) != Some(Ok(5)) {
            thread::yield_now();
        }
    }

    #[test]
    fn an_answer_is_good_for_a_while() {
        let start = Instant::now();
        let mut probe = Probe::default();
        while probe.poll(start, || Ok(1)).is_none() {
            thread::yield_now();
        }
        let soon = start + Probe::<u32>::INTERVAL / 2;
        assert_eq!(probe.poll(soon, || panic!("asked too soon")), Some(Ok(1)));
        let later = start + Probe::<u32>::INTERVAL;
        while probe.poll(later, || Ok(2)) != Some(Ok(2)) {
            thread::yield_now();
        }
    }
}
