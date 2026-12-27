use std::time::Duration;

use gpui::{
    Context, Entity, IntoElement, Pixels, Render, SharedString, Subscription, Task, Window, div,
    prelude::*, px,
};
use jiff::tz::TimeZone;
use monitor_core::Timestamp;
use monitor_design::{
    Button, Chip, Segment, SegmentedButtons, TabularNumbers, Theme, TimeTrack, TypeScaleExt,
    WindowFrame, type_scale,
};

use super::sidebar;
use crate::{
    config::{AppConfig, TimeSpan},
    format,
    time_machine::{Survey, TimeMachine},
};

impl TimeSpan {
    const ALL: [Self; 3] = [Self::TenMinutes, Self::Hour, Self::Day];

    fn label(self) -> &'static str {
        match self {
            Self::TenMinutes => "10 min",
            Self::Hour => "1 h",
            Self::Day => "24 h",
        }
    }

    fn duration(self) -> Duration {
        Duration::from_secs(match self {
            Self::TenMinutes => 10 * 60,
            Self::Hour => 60 * 60,
            Self::Day => 24 * 60 * 60,
        })
    }

    /// How far the step buttons go, and their label.
    fn step(self) -> (Duration, &'static str) {
        match self {
            Self::TenMinutes => (Duration::from_secs(1), "1 s"),
            Self::Hour => (Duration::from_secs(10), "10 s"),
            Self::Day => (Duration::from_secs(5 * 60), "5 min"),
        }
    }

    /// How long each bar of CPU usage lasts.
    fn bar(self) -> Duration {
        Duration::from_secs(match self {
            Self::TenMinutes => 5,
            Self::Hour => 30,
            Self::Day => 10 * 60,
        })
    }
}

const PADDING: Pixels = px(24.);
const STEP_WIDTH: Pixels = px(76.);
const GAP: Pixels = px(8.);

/// Shows when something was recorded, goes back in time, and to live again.
pub struct TimeBar {
    machine: Entity<TimeMachine>,
    /// Where the visible stretch of time ends, or `None` while it follows the present.
    end: Option<Timestamp>,
    /// The one the visible stretch was last fitted to.
    span: TimeSpan,
    _machine: Subscription,
    _config: Subscription,
    /// The present moves on even if nothing else happens.
    _clock: Task<()>,
}

impl TimeBar {
    pub const HEIGHT: Pixels = px(132.);

    pub fn new(cx: &mut Context<Self>) -> Self {
        let machine = TimeMachine::global(cx);
        let this = Self {
            end: None,
            span: cx.global::<AppConfig>().history.span,
            _machine: cx.observe(&machine, |_, _, cx| cx.notify()),
            _config: cx.observe_global::<AppConfig>(Self::follow_config),
            machine,
            _clock: cx.spawn(async move |this, cx| {
                loop {
                    let executor = cx.background_executor().clone();
                    executor.timer(Duration::from_secs(1)).await;
                    if this.update(cx, |this, cx| this.changed(cx)).is_err() {
                        return;
                    }
                }
            }),
        };
        this.survey(cx);
        this
    }

    fn changed(&mut self, cx: &mut Context<Self>) {
        self.survey(cx);
        cx.notify();
    }

    fn follow_config(&mut self, cx: &mut Context<Self>) {
        let span = cx.global::<AppConfig>().history.span;
        if span != self.span {
            let now = Timestamp::now();
            let before = self.reach(now);
            self.span = span;
            // Zooms in on the moment being shown, if it is in sight.
            let moment = self.machine.read(cx).moment();
            let shown = moment.filter(|moment| before.contains(*moment));
            let middle = before.from.after(before.to.since(before.from) / 2);
            if let Some(center) = shown.or(self.end.map(|_| middle)) {
                self.end_at(center.after(span.duration() / 2), now, cx);
            }
        }
        self.changed(cx);
    }

    /// The stretch of time that is visible.
    fn reach(&self, now: Timestamp) -> Reach {
        let to = self.end.map_or(now, |end| end.min(now));
        Reach {
            from: to.before(self.span.duration()),
            to,
        }
    }

    /// Moves the visible stretch, but not beyond the present or the first recording.
    fn end_at(&mut self, end: Timestamp, now: Timestamp, cx: &Context<Self>) {
        let start = self.machine.read(cx).start().unwrap_or(now);
        let end = end.max(start.after(self.span.duration()));
        self.end = (end < now).then_some(end);
    }

    /// Goes to `target`, or to live if that is the present, and brings it into sight.
    fn go_to(&mut self, target: Timestamp, cx: &mut Context<Self>) {
        let now = Timestamp::now();
        let Some(start) = self.machine.read(cx).start() else {
            return;
        };
        if target >= now {
            return self.go_live(cx);
        }
        let target = target.max(start.min(now.before(self.span.duration())));
        let reach = self.reach(now);
        if target < reach.from {
            self.end_at(target.after(self.span.duration()), now, cx);
        } else if target > reach.to {
            self.end_at(target, now, cx);
        }
        self.machine
            .update(cx, |machine, cx| machine.go_to(target, cx));
        self.changed(cx);
    }

    fn go_live(&mut self, cx: &mut Context<Self>) {
        self.end = None;
        self.machine.update(cx, |machine, cx| machine.go_live(cx));
        self.changed(cx);
    }

    /// `reach` is what was visible when `position` was pointed at.
    fn scrub(&mut self, reach: Reach, position: f32, cx: &mut Context<Self>) {
        // The very edge is hard to hit.
        const LIVE_EDGE: f32 = 0.99;
        if self.end.is_none() && position >= LIVE_EDGE {
            self.go_live(cx);
        } else {
            self.go_to(reach.moment(position), cx);
        }
    }

    fn slide(&mut self, reach: Reach, by: f32, cx: &mut Context<Self>) {
        self.end_at(reach.moment(1. - by), Timestamp::now(), cx);
        self.changed(cx);
    }

    /// Has the recordings looked at, unless what is known about them will do.
    fn survey(&self, cx: &mut Context<Self>) {
        let now = Timestamp::now();
        let reach = self.reach(now);
        let activity = cx.global::<AppConfig>().history.activity;
        let levels_every = activity.then(|| self.span.bar());
        // Looks a bit further than is visible, so that sliding does not reveal blanks.
        let margin = self.span.duration() / 4;
        let up_to_date = self.machine.read(cx).overview().is_some_and(|overview| {
            let survey = overview.survey;
            // Nothing was found while the recordings were still being opened.
            !overview.recorded.is_empty()
                && survey.levels_every == levels_every
                && survey.from <= reach.from.before(margin / 2)
                && survey.to >= reach.to.after(margin / 2)
                && now.since(overview.made) < self.span.bar() / 4
        });
        if !up_to_date {
            let survey = Survey {
                from: reach.from.before(margin),
                to: reach.to.after(margin),
                levels_every,
            };
            self.machine
                .update(cx, |machine, cx| machine.survey(survey, cx));
        }
    }

    fn track(&self, reach: Reach, now: Timestamp, width: Pixels, cx: &Context<Self>) -> TimeTrack {
        let scheme = Theme::of(cx);
        let machine = self.machine.read(cx);
        let mut track = TimeTrack::new("time")
            .ticks(reach.ticks(width).map(|(position, time)| {
                let label = format::clock(time);
                (position, label)
            }))
            .hover_label(move |position| format::moment(reach.moment(position)));
        if let Some(overview) = machine.overview() {
            let every = overview.survey.levels_every.unwrap_or_default();
            // After it was made, more may have been recorded.
            let known = overview.survey.from..overview.survey.to.min(overview.made);
            let recorded = overview.recorded.iter();
            track =
                track
                    .recorded(
                        reach.positions(known.start, known.end),
                        recorded.map(|stretch| reach.positions(stretch.from, stretch.to)),
                    )
                    .levels(overview.levels.iter().map(|(start, level)| {
                        (reach.positions(*start, start.after(every)), *level)
                    }));
        }
        track = match machine.moment() {
            Some(moment) => {
                let (color, on_color) = if machine.has_data() {
                    (scheme.tertiary, scheme.on_tertiary)
                } else {
                    (scheme.error, scheme.on_error)
                };
                let label = format::moment(moment);
                track.playhead(reach.position(moment), label, color, on_color)
            }
            None => {
                let position = reach.position(now);
                track.playhead(position, "Live", scheme.primary, scheme.on_primary)
            }
        };
        if machine.start().is_none() {
            return track;
        }
        track
            .on_scrub(cx.processor(move |this, position, _, cx| this.scrub(reach, position, cx)))
            .on_slide(cx.processor(move |this, by, _, cx| this.slide(reach, by, cx)))
    }
}

/// The stretch of time that is visible.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Reach {
    from: Timestamp,
    to: Timestamp,
}

impl Reach {
    fn contains(self, moment: Timestamp) -> bool {
        (self.from..=self.to).contains(&moment)
    }

    /// From 0 to 1, or beyond if it is out of sight.
    fn position(self, moment: Timestamp) -> f32 {
        let length = self.to.since(self.from).as_millis().max(1) as f64;
        ((moment.0 as f64 - self.from.0 as f64) / length) as f32
    }

    fn positions(self, from: Timestamp, to: Timestamp) -> std::ops::Range<f32> {
        self.position(from)..self.position(to)
    }

    fn moment(self, position: f32) -> Timestamp {
        let length = self.to.since(self.from).as_millis() as f64;
        Timestamp((self.from.0 as f64 + length * f64::from(position)).max(0.) as u64)
    }

    /// Round local times, as close together as their labels allow, and their positions.
    fn ticks(self, width: Pixels) -> impl Iterator<Item = (f32, Timestamp)> {
        const MINUTE: u64 = 60 * 1000;
        const STEPS: [u64; 9] = [1, 2, 5, 10, 15, 30, 60, 3 * 60, 6 * 60];
        const SPACING: Pixels = px(72.);
        let most = (width / SPACING).max(1.) as u64;
        let length = self.to.since(self.from).as_millis() as u64;
        let step = STEPS
            .map(|minutes| minutes * MINUTE)
            .into_iter()
            .find(|step| length / step <= most)
            .unwrap_or(12 * 60 * MINUTE);
        // Hours are not round in UTC everywhere.
        let offset = jiff::Timestamp::from_millisecond(self.to.0 as i64)
            .map(|time| time.to_zoned_datetime(TimeZone::system()).offset())
            .map_or(0, |offset| i64::from(offset.seconds()) * 1000);
        let local = |time: Timestamp| time.0.saturating_add_signed(offset);
        (local(self.from).div_ceil(step)..=local(self.to) / step).map(move |index| {
            let time = Timestamp((index * step).saturating_add_signed(-offset));
            (self.position(time), time)
        })
    }
}

impl Render for TimeBar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let config = cx.global::<AppConfig>().history;
        let now = Timestamp::now();
        let machine = self.machine.read(cx);
        let (moment, has_data, start) = (machine.moment(), machine.has_data(), machine.start());
        let scheme = *Theme::of(cx);
        // The rest is padding, step buttons and gaps.
        let track_width = WindowFrame::content_size(window).width
            - sidebar::width(window, cx)
            - (PADDING + STEP_WIDTH + GAP) * 2.;

        let (title, color): (SharedString, _) = match moment {
            Some(moment) if machine.load_error().is_some() => {
                let _ = moment;
                ("History unavailable".into(), scheme.error)
            }
            Some(moment) if has_data => (format::moment(moment), scheme.tertiary),
            // The playhead still tells the time.
            Some(_) => ("Nothing recorded".into(), scheme.error),
            None => ("Live".into(), scheme.primary),
        };

        let step_button = |id: &'static str, sign: &str, forward: bool| {
            let (step, label) = config.span.step();
            let button = Button::new(id, format!("{sign}{label}"))
                .text()
                .disabled(start.is_none() || (forward && moment.is_none()))
                .on_click(cx.listener(move |this, _, _, cx| {
                    let from = moment.unwrap_or_else(Timestamp::now);
                    let target = if forward {
                        from.after(step)
                    } else {
                        from.before(step)
                    };
                    this.go_to(target, cx);
                }));
            div()
                .w(STEP_WIDTH)
                .h(TimeTrack::TRACK_CENTER * 2.)
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .child(button)
        };

        div()
            .size_full()
            .flex()
            .flex_col()
            .justify_center()
            .gap_2()
            .px(PADDING)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .type_emphasized(type_scale::TITLE_MEDIUM)
                            .tabular_numbers()
                            .text_color(color)
                            .child(title),
                    )
                    // Also after sliding away from the present without going to a moment.
                    .children((moment.is_some() || self.end.is_some()).then(|| {
                        div().debug_selector(|| "live".into()).child(
                            Button::new("live", "Back to live")
                                .filled()
                                .on_click(cx.listener(|this, _, _, cx| this.go_live(cx))),
                        )
                    }))
                    .child(
                        Chip::new("record", "Record")
                            .filter(config.record)
                            .on_click(move |_, _, cx| {
                                AppConfig::update(cx, |app| app.history.record = !config.record);
                            }),
                    )
                    .child(
                        Chip::new("activity", "CPU")
                            .filter(config.activity)
                            .on_click(move |_, _, cx| {
                                AppConfig::update(cx, |app| {
                                    app.history.activity = !config.activity;
                                });
                            }),
                    )
                    .child(
                        SegmentedButtons::new(
                            "span",
                            TimeSpan::ALL.map(|span| Segment::label(span.label())),
                            TimeSpan::ALL
                                .iter()
                                .position(|span| *span == config.span)
                                .unwrap_or_default(),
                        )
                        .on_change(|index, _, cx| {
                            AppConfig::update(cx, |app| app.history.span = TimeSpan::ALL[index]);
                        }),
                    ),
            )
            .child(
                div()
                    .flex()
                    .gap(GAP)
                    .child(step_button("back", "−", false))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .debug_selector(|| "time-track".into())
                            .child(self.track(self.reach(now), now, track_width, cx)),
                    )
                    .child(step_button("forward", "+", true)),
            )
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use gpui::{
        Modifiers, MouseButton, ScrollDelta, ScrollEvent, TestAppContext, VisualTestContext, point,
    };

    use super::*;
    use crate::views::testing::{click, fake_app};

    fn at(seconds: u64) -> Timestamp {
        Timestamp(seconds * 1000)
    }

    #[test]
    fn positions_and_moments_match_also_out_of_sight() {
        let reach = Reach {
            from: at(900),
            to: at(1000),
        };
        for (position, moment) in [(0., 900), (0.5, 950), (1., 1000), (-1., 800), (2., 1100)] {
            assert_eq!(reach.moment(position), at(moment));
            assert_eq!(reach.position(at(moment)), position);
        }
    }

    #[test]
    fn ticks_are_round_and_have_room() {
        const HOUR: u64 = 60 * 60;
        for (hours, width) in [(1, 300.), (1, 2000.), (24, 480.), (24, 3000.)] {
            let to = at(1_790_000_123);
            let from = to.before(Duration::from_secs(hours * HOUR));
            let ticks: Vec<_> = Reach { from, to }.ticks(px(width)).collect();
            assert!(ticks.len() >= 2, "{hours} h in {width} px");
            for pair in ticks.windows(2) {
                assert!((pair[1].0 - pair[0].0) * width >= 71.);
            }
            for (position, time) in ticks {
                assert!((0. ..=1.).contains(&position));
                assert_eq!(time.0 % 60_000, 0);
            }
        }
    }

    #[gpui::test]
    fn slides_and_scrubs_through_time(cx: &mut TestAppContext) {
        let _app = cx.update(fake_app);
        cx.update(|cx| AppConfig::update(cx, |app| app.history.record = true));
        let machine = cx.update(|cx| TimeMachine::global(cx));
        let started = Instant::now();
        while machine.read_with(cx, |machine, _| machine.start().is_none()) {
            assert!(started.elapsed() < Duration::from_secs(5), "no recording");
            std::thread::sleep(Duration::from_millis(1));
        }
        let (bar, cx) = cx.add_window_view(|_, cx| TimeBar::new(cx));
        cx.run_until_parked();
        let moment = |cx: &mut VisualTestContext| {
            cx.run_until_parked();
            machine.read_with(cx, |machine, _| machine.moment())
        };
        let ago = |moment: Option<Timestamp>| Timestamp::now().since(moment.unwrap()).as_secs();
        let track = cx.debug_bounds("time-track").unwrap();
        let spot = |part: f32| point(track.left() + track.size.width * part, track.center().y);
        assert!(machine.read_with(cx, |machine, _| {
            machine
                .overview()
                .is_some_and(|overview| !overview.recorded.is_empty())
        }));

        // Also where nothing was recorded.
        cx.simulate_mouse_down(spot(0.5), MouseButton::Left, Modifiers::default());
        assert!((298..=302).contains(&ago(moment(cx))));
        assert!(!machine.read_with(cx, |machine, _| machine.has_data()));
        cx.simulate_mouse_move(spot(0.75), MouseButton::Left, Modifiers::default());
        assert!((148..=152).contains(&ago(moment(cx))));
        // All the way to the end is live again.
        cx.simulate_mouse_move(spot(1.2), MouseButton::Left, Modifiers::default());
        assert_eq!(moment(cx), None);
        cx.simulate_mouse_up(spot(1.2), MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_move(spot(0.5), None, Modifiers::default());
        assert_eq!(moment(cx), None, "no longer dragging");

        // There is nothing before the first recording to slide to.
        let scroll = |lines: f32, cx: &mut VisualTestContext| {
            cx.simulate_event(ScrollEvent {
                position: spot(0.5),
                delta: ScrollDelta::Lines(point(0., lines)),
                ..Default::default()
            });
            cx.run_until_parked();
        };
        scroll(3., cx);
        assert_eq!(bar.read_with(cx, |bar, _| bar.end), None);
    }

    #[gpui::test]
    fn the_visible_stretch_stays_within_the_recordings(cx: &mut TestAppContext) {
        let _app = cx.update(fake_app);
        let (bar, cx) = cx.add_window_view(|_, cx| TimeBar::new(cx));
        bar.update(cx, |bar, cx| {
            let now = Timestamp::now();
            // Nothing is recorded yet, or only just.
            bar.end_at(now.before(Duration::from_secs(9000)), now, cx);
            assert_eq!(bar.end, None);
            assert_eq!(bar.reach(now).to, now);
            // As if there were older recordings.
            bar.end = Some(now.before(Duration::from_secs(300)));
            assert_eq!(bar.reach(now).from, now.before(Duration::from_secs(900)));
            cx.notify();
        });
        cx.run_until_parked();
        // Without having gone to any moment.
        click("live", cx);
        assert_eq!(bar.read_with(cx, |bar, _| bar.end), None);
    }
}
