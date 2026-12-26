//! Takes the whole app to a past moment, and back to live.

use std::time::Duration;

use gpui::{App, Context, Entity, Global, Subscription, Task, prelude::*};
use monitor_core::{CpuSnapshot, Timestamp};
use monitor_history::{Recorder, Stretch, Timeline};

use crate::{
    config::AppConfig,
    hub::{Hub, Moment},
};

pub struct TimeMachine {
    recorder: Recorder,
    /// The moment being shown, or `None` when live.
    moment: Option<Timestamp>,
    /// Whether anything was recorded at that moment.
    has_data: bool,
    loading: Option<Task<()>>,
    overview: Option<Overview>,
    surveying: Option<Task<()>>,
    /// What to look at next, once the current survey is done.
    wanted_survey: Option<Survey>,
    _config: Subscription,
}

/// A part of the recordings to look at as a whole.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Survey {
    pub from: Timestamp,
    pub to: Timestamp,
    /// How long each level lasts, or `None` to do without them.
    pub levels_every: Option<Duration>,
}

/// When something was recorded, and how busy the machine was then.
pub struct Overview {
    pub survey: Survey,
    pub made: Timestamp,
    pub recorded: Vec<Stretch>,
    /// CPU usage from 0 to 1, by when each period starts.
    pub levels: Vec<(Timestamp, f32)>,
}

impl Overview {
    fn new(survey: Survey, timeline: &Timeline) -> Self {
        let Survey { from, to, .. } = survey;
        let usage = |cpu: &CpuSnapshot| Some(cpu.usage.as_ref()?.total / 100.);
        let levels = survey
            .levels_every
            .map(|every| timeline.levels(from, to, every, usage));
        Self {
            survey,
            made: Timestamp::now(),
            recorded: timeline.stretches(from, to),
            levels: levels.unwrap_or_default(),
        }
    }
}

struct GlobalTimeMachine(Entity<TimeMachine>);

impl Global for GlobalTimeMachine {}

impl TimeMachine {
    /// Needs the [`Hub`] and the [`AppConfig`].
    pub fn init(recorder: Recorder, cx: &mut App) {
        let machine = cx.new(|cx| {
            let this = Self {
                recorder,
                moment: None,
                has_data: true,
                loading: None,
                overview: None,
                surveying: None,
                wanted_survey: None,
                _config: cx.observe_global::<AppConfig>(Self::follow_config),
            };
            this.apply_recording(cx);
            this
        });
        cx.set_global(GlobalTimeMachine(machine));
    }

    pub fn global(cx: &App) -> Entity<Self> {
        cx.global::<GlobalTimeMachine>().0.clone()
    }

    fn follow_config(&mut self, cx: &mut Context<Self>) {
        self.apply_recording(cx);
        // Without the time bar there would be no way back.
        if !cx.global::<AppConfig>().history.time_bar {
            self.go_live(cx);
        }
    }

    fn apply_recording(&self, cx: &App) {
        let on = cx.global::<AppConfig>().history.record;
        self.recorder.set_recording(on);
        cx.global::<Hub>().set_recording(on);
    }

    pub fn moment(&self) -> Option<Timestamp> {
        self.moment
    }

    pub fn has_data(&self) -> bool {
        self.has_data
    }

    /// The oldest moment there is to go to.
    pub fn start(&self) -> Option<Timestamp> {
        self.recorder.timeline().start()
    }

    pub fn go_to(&mut self, moment: Timestamp, cx: &mut Context<Self>) {
        if self.moment.is_none() {
            cx.global::<Hub>().clone().set_live(false, cx);
            monitor_design::hold_still(true, cx);
        }
        self.moment = Some(moment);
        cx.notify();
        // One at a time: dragging asks for moments faster than they may load.
        if self.loading.is_none() {
            self.load(moment, cx);
        }
    }

    pub fn go_live(&mut self, cx: &mut Context<Self>) {
        if self.moment.take().is_none() {
            return;
        }
        self.loading = None;
        self.has_data = true;
        cx.global::<Hub>().clone().set_live(true, cx);
        monitor_design::hold_still(false, cx);
        cx.notify();
    }

    fn load(&mut self, moment: Timestamp, cx: &mut Context<Self>) {
        let loader = cx.global::<Hub>().loader();
        let timeline = self.recorder.timeline().clone();
        let load = cx
            .background_executor()
            .spawn(async move { loader.load(&timeline, moment) });
        self.loading = Some(cx.spawn(async move |this, cx| {
            let loaded = load.await;
            // Fails only if the app is quitting.
            let _ = this.update(cx, |this, cx| this.loaded(moment, loaded, cx));
        }));
    }

    fn loaded(&mut self, moment: Timestamp, loaded: Moment, cx: &mut Context<Self>) {
        self.loading = None;
        self.has_data = loaded.iter().any(|(_, snapshot)| snapshot.is_some());
        cx.global::<Hub>().clone().show(loaded, cx);
        cx.notify();
        if let Some(wanted) = self.moment.filter(|wanted| *wanted != moment) {
            self.load(wanted, cx);
        }
    }
    /// The latest finished survey.
    pub fn overview(&self) -> Option<&Overview> {
        self.overview.as_ref()
    }

    /// Replaces the overview, in the background.
    pub fn survey(&mut self, survey: Survey, cx: &mut Context<Self>) {
        // One at a time, as in `go_to`.
        if self.surveying.is_some() {
            self.wanted_survey = Some(survey);
            return;
        }
        let timeline = self.recorder.timeline().clone();
        let overview = cx
            .background_executor()
            .spawn(async move { Overview::new(survey, &timeline) });
        self.surveying = Some(cx.spawn(async move |this, cx| {
            let overview = overview.await;
            // Fails only if the app is quitting.
            let _ = this.update(cx, |this, cx| {
                this.overview = Some(overview);
                this.surveying = None;
                cx.notify();
                if let Some(wanted) = this.wanted_survey.take() {
                    this.survey(wanted, cx);
                }
            });
        }));
    }
}
