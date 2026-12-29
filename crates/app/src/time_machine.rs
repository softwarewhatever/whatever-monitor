//! Takes the whole app to a past moment, and back to live.

use std::sync::{Arc, Weak};

use gpui::{App, Context, Entity, Global, Subscription, Task, prelude::*};
use monitor_core::Timestamp;

pub use crate::backend::{HistoryError, Overview, Survey};
use crate::{
    backend::{Backend, Moment},
    config::AppConfig,
    hub::{ChartsByTopic, Hub},
};

/// A machine whose hub goes to the past.
struct Traveler {
    hub: Hub,
    /// Whether anything was recorded at the moment being shown.
    has_data: bool,
    /// The latest error while loading a past moment, distinct from "nothing was recorded".
    load_error: Option<HistoryError>,
    loading: Option<Task<()>>,
}

impl Traveler {
    fn new(hub: Hub) -> Self {
        Self {
            hub,
            has_data: true,
            load_error: None,
            loading: None,
        }
    }

    fn return_to_live(&mut self, cx: &mut App) {
        self.hub.set_live(true, cx);
        *self = Self::new(self.hub.clone());
    }
}

/// All the machines in sight go to the same moment, each with its own recordings.
pub struct TimeMachine {
    /// The moment being shown, or `None` when live.
    moment: Option<Timestamp>,
    /// The selected machine. The time bar is about its recordings.
    main: Traveler,
    /// Other machines that are shown next to it.
    companions: Vec<Traveler>,
    overview: Option<Overview>,
    /// The overviews of the machines shown before, to have something until the next survey.
    other_overviews: Vec<(Weak<dyn Backend>, Overview)>,
    surveying: Option<Task<()>>,
    /// What to look at next, once the current survey is done.
    wanted_survey: Option<Survey>,
    _config: Subscription,
}

struct GlobalTimeMachine(Entity<TimeMachine>);

impl Global for GlobalTimeMachine {}

impl TimeMachine {
    /// Needs the [`Hub`] and the [`AppConfig`].
    pub fn init(cx: &mut App) {
        let machine = cx.new(|cx| {
            let this = Self {
                moment: None,
                main: Traveler::new(cx.global::<Hub>().clone()),
                companions: Vec::new(),
                overview: None,
                other_overviews: Vec::new(),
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

    fn travelers(&self) -> impl Iterator<Item = &Traveler> {
        std::iter::once(&self.main).chain(&self.companions)
    }

    fn travelers_mut(&mut self) -> impl Iterator<Item = &mut Traveler> {
        std::iter::once(&mut self.main).chain(&mut self.companions)
    }

    /// Starts over in the present with another main machine, and without companions.
    pub fn switch_to(&mut self, hub: Hub, cx: &mut Context<Self>) {
        for traveler in self.travelers_mut() {
            traveler.return_to_live(cx);
        }
        self.companions.clear();
        let left = std::mem::replace(&mut self.main, Traveler::new(hub)).hub;
        let (left, backend) = (left.backend(), self.main.hub.backend());
        if let Some(overview) = self.overview.take() {
            self.other_overviews.push((Arc::downgrade(&left), overview));
        }
        self.other_overviews
            .retain(|(other, _)| other.strong_count() > 0);
        let is_current =
            |other: &Weak<dyn Backend>| std::ptr::addr_eq(other.as_ptr(), Arc::as_ptr(&backend));
        let known = self
            .other_overviews
            .iter()
            .position(|(other, _)| is_current(other));
        self.overview = known.map(|index| self.other_overviews.swap_remove(index).1);
        self.surveying = None;
        self.wanted_survey = None;
        self.moment = None;
        monitor_design::hold_still(false, cx);
        self.apply_recording(cx);
        cx.notify();
    }

    /// Takes other machines along, and lets go of those that are not in `hubs`.
    pub fn set_companions(&mut self, hubs: Vec<Hub>, cx: &mut Context<Self>) {
        let is_there = |this: &Self, hub: &Hub| this.travelers().any(|it| it.hub.is_same(hub));
        let (kept, left): (Vec<_>, Vec<_>) = std::mem::take(&mut self.companions)
            .into_iter()
            .partition(|companion| hubs.iter().any(|hub| hub.is_same(&companion.hub)));
        self.companions = kept;
        let mut has_changed = !left.is_empty();
        for mut companion in left {
            companion.return_to_live(cx);
        }
        for hub in hubs {
            if is_there(self, &hub) {
                continue;
            }
            has_changed = true;
            self.companions.push(Traveler::new(hub.clone()));
            if let Some(moment) = self.moment {
                hub.set_live(false, cx);
                // The present must not be next to the past while that loads.
                hub.show_nothing(moment, cx);
                self.load(&hub, moment, cx);
            }
        }
        if has_changed {
            cx.notify();
        }
    }

    /// Whether what `hub` shows is of the moment being shown, or else of the present.
    pub fn takes_along(&self, hub: &Hub) -> bool {
        self.travelers().any(|it| it.hub.is_same(hub))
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
        self.main.hub.backend().set_recording(on);
    }

    pub fn moment(&self) -> Option<Timestamp> {
        self.moment
    }

    /// Whether anything was recorded at that moment, on any of the machines.
    pub fn has_data(&self) -> bool {
        self.travelers().any(|it| it.has_data)
    }

    /// Of the main machine.
    pub fn load_error(&self) -> Option<&HistoryError> {
        self.main.load_error.as_ref()
    }

    /// The oldest moment there is to go to.
    pub fn start(&self) -> Option<Timestamp> {
        let starts = self.travelers();
        let starts = starts.filter_map(|it| it.hub.backend().history_start());
        starts.min()
    }

    pub fn go_to(&mut self, moment: Timestamp, cx: &mut Context<Self>) {
        if self.moment.replace(moment).is_none() {
            for traveler in self.travelers() {
                traveler.hub.set_live(false, cx);
            }
            monitor_design::hold_still(true, cx);
        }
        cx.notify();
        let hubs: Vec<_> = self.travelers().map(|it| it.hub.clone()).collect();
        for hub in hubs {
            self.load(&hub, moment, cx);
        }
    }

    pub fn go_live(&mut self, cx: &mut Context<Self>) {
        if self.moment.take().is_none() {
            return;
        }
        for traveler in self.travelers_mut() {
            traveler.return_to_live(cx);
        }
        monitor_design::hold_still(false, cx);
        cx.notify();
    }

    /// Loads the moment again where that failed, now that a connection is back.
    pub fn retry(&mut self, cx: &mut Context<Self>) {
        let Some(moment) = self.moment else {
            return;
        };
        let failed = self.travelers().filter(|it| it.load_error.is_some());
        let failed: Vec<_> = failed.map(|it| it.hub.clone()).collect();
        for hub in failed {
            self.load(&hub, moment, cx);
        }
    }

    /// One moment at a time for each machine: dragging asks for them faster than they may load.
    fn load(&mut self, hub: &Hub, moment: Timestamp, cx: &mut Context<Self>) {
        let mut travelers = self.travelers_mut();
        let Some(traveler) = travelers.find(|it| it.hub.is_same(hub) && it.loading.is_none())
        else {
            return;
        };
        let backend = hub.backend();
        let wanted = hub.wanted_charts();
        let load = cx.background_executor().spawn(async move {
            let snapshots = backend.restore_moment(moment)?;
            // Without them, there still are those of the snapshots.
            let charts = wanted.and_then(|(topics, slot)| {
                let charts = backend.charts(&topics, moment, slot);
                charts.ok()
            });
            Ok((snapshots, charts.unwrap_or_default()))
        });
        let hub = hub.clone();
        traveler.loading = Some(cx.spawn(async move |this, cx| {
            let result = load.await;
            // Fails only if the app is quitting.
            let _ = this.update(cx, |this, cx| this.loaded(&hub, moment, result, cx));
        }));
    }

    fn loaded(
        &mut self,
        hub: &Hub,
        moment: Timestamp,
        result: Result<(Moment, ChartsByTopic), HistoryError>,
        cx: &mut Context<Self>,
    ) {
        let traveler = self.travelers_mut().find(|it| it.hub.is_same(hub));
        let Some(traveler) = traveler else {
            return;
        };
        traveler.loading = None;
        match result {
            Ok((loaded, charts)) => {
                traveler.load_error = None;
                traveler.has_data = loaded.iter().any(|(_, snapshot)| snapshot.is_some());
                hub.show(moment, loaded, charts, cx);
            }
            Err(error) => {
                traveler.load_error = Some(error);
                traveler.has_data = false;
                // What it still shows is of another moment.
                hub.show_nothing(moment, cx);
            }
        }
        cx.notify();
        if let Some(wanted) = self.moment.filter(|wanted| *wanted != moment) {
            self.load(hub, wanted, cx);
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
        let backend = self.main.hub.backend();
        let overview = cx
            .background_executor()
            .spawn(async move { backend.survey(survey) });
        self.surveying = Some(cx.spawn(async move |this, cx| {
            let overview = overview.await;
            // Fails only if the app is quitting.
            let _ = this.update(cx, |this, cx| {
                match overview {
                    Ok(overview) => this.overview = Some(overview),
                    Err(error) => log::warn!("could not survey history: {error}"),
                }
                this.surveying = None;
                cx.notify();
                if let Some(wanted) = this.wanted_survey.take() {
                    this.survey(wanted, cx);
                }
            });
        }));
    }
}
