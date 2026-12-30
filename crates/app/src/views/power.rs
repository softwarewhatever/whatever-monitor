//! The chart of how much power a part of the machine uses or used. It is apart from the main chart of
//! its page, unless it is chosen to be [beside](super::chart::Beside) its lines.

use gpui::{
    App, Context, Entity, IntoElement, Pixels, Render, SharedString, Size, StyleRefinement,
    Subscription, Window, prelude::*,
};
use monitor_core::SensorSamples;
use monitor_design::{ChartClass, ChartStyle, ClickMenu, Theme};

use super::{
    chart::{Legend, MIN_CHART_HEIGHT, Measured, overlaid_chart},
    page::adaptive,
    plot::{Line, Unit, plot},
};
use crate::{
    config::{AppConfig, ChartConfig},
    format,
    hub::ChartClock,
};

pub const POWER: &str = "Power";

/// What a chart of power shows.
pub struct Power {
    pub samples: SensorSamples,
    /// In watts, like the samples.
    pub current: Option<f32>,
    /// Mostly [`POWER`], unless there is more to say about what it is of.
    pub label: &'static str,
}

/// The part of the machine that a [`PowerChart`] is about, with its subscriptions.
pub trait PowerSource: Sized + 'static {
    /// Unique, also for tests.
    const NAME: &'static str;

    fn new(cx: &mut Context<PowerChart<Self>>) -> Self;

    /// Of the page it is on, but with a style of its own.
    fn config(app: &AppConfig) -> ChartConfig;

    fn style(app: &mut AppConfig) -> &mut ChartStyle;

    /// Of the snapshot that the power is from.
    fn clock(&self, cx: &App) -> ChartClock;

    /// `None` if there is nothing to show it of.
    fn power(&self, cx: &App) -> Option<Power>;
}

/// It is redrawn on every frame while it slides, so it is a view of its own. Show it with
/// [`PowerChart::element`].
pub struct PowerChart<S> {
    source: S,
    _config: Subscription,
}

impl<S: PowerSource> PowerChart<S> {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            source: S::new(cx),
            _config: cx.observe_global::<AppConfig>(|_, cx| cx.notify()),
        }
    }

    /// Takes little of the page, unless it is `alone` there, without any other chart.
    pub fn element(this: &Entity<Self>, alone: bool) -> impl IntoElement + use<S> {
        let height = MIN_CHART_HEIGHT + Legend::LINE_HEIGHT + Legend::GAP;
        let style = StyleRefinement::default().w_full();
        this.clone().cached(if alone {
            style.flex_1().min_h(height)
        } else {
            style.flex_none().h(height)
        })
    }

    fn content(&mut self, size: Size<Pixels>, cx: &mut Context<Self>) -> impl IntoElement + use<S> {
        let config = S::config(cx.global::<AppConfig>());
        let style = ChartClass::Values.resolve(config.style);
        let color = Theme::of(cx).primary;
        let power = self.source.power(cx);
        let label: SharedString = power.as_ref().map_or(POWER, |power| power.label).into();
        let current = power.as_ref().and_then(|power| power.current);
        let clock = self.source.clock(cx);
        let line = power.map(|power| Line {
            measured: Measured {
                track: POWER.into(),
                samples: power.samples.samples,
                end: power.samples.end,
                seconds: clock.seconds(1),
                clock,
            },
            name: label.clone(),
            color,
            unit: Unit::watts(),
            metric: POWER.into(),
        });
        let (tracks, axes) = plot(line.into_iter().collect());
        let legend = vec![(label, format::watts(current), color)];
        let legend = Legend::render(legend, size.width, cx);
        let chart = overlaid_chart(tracks, Some(legend), config, axes, style, cx);
        ClickMenu::new(S::NAME, chart, []).styles(ChartClass::Values, style, |style, cx| {
            AppConfig::update(cx, |app| *S::style(app) = style);
        })
    }
}

impl<S: PowerSource> Render for PowerChart<S> {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        super::testing::count_render(S::NAME);
        adaptive(cx, Self::content)
    }
}

#[cfg(test)]
mod tests {
    use gpui::{TestAppContext, VisualTestContext, px, size};
    use monitor_core::{CpuSnapshot, Timestamp};

    use super::*;
    use crate::{
        hub::Hub,
        layout::Page,
        time_machine::TimeMachine,
        views::{
            RootView, cpu,
            testing::{click, fake_app, fake_gpus, fake_memory},
        },
    };

    const PAGES: [(Page, &str); 3] = [
        (Page::Cpu, "CpuPower"),
        (Page::Memory, "MemoryPower"),
        (Page::Gpu, "GpuPower"),
    ];

    fn show(page: Page, cx: &mut VisualTestContext) {
        cx.update(|_, cx| AppConfig::update(cx, |app| app.layout.show_alone(page)));
        cx.run_until_parked();
    }

    #[gpui::test]
    fn each_page_can_hide_it_and_choose_its_style(cx: &mut TestAppContext) {
        let (hub, _engine, wakes) = cx.update(fake_app);
        cx.update(|cx| AppConfig::update(cx, |app| app.appearance.reduced_motion = true));
        let (_root, cx) = cx.add_window_view(RootView::new);
        cx.simulate_resize(size(px(900.), px(1600.)));
        for (page, chart) in PAGES {
            show(page, cx);
            cx.update(|_, cx| hub.deliver_next(&wakes, cx));
            cx.run_until_parked();
            assert!(cx.debug_bounds(chart).is_some(), "{chart}");
            click(chart, cx);
            click("style-Bars", cx);
            let style = cx.update(|_, cx| {
                let app = cx.global::<AppConfig>();
                match page {
                    Page::Cpu => app.cpu.power_style,
                    Page::Memory => app.memory.power_style,
                    _ => app.gpu.power_style,
                }
            });
            assert_eq!(style, ChartStyle::Bars, "{chart}");

            click("toggle-Power", cx);
            assert!(cx.debug_bounds(chart).is_none(), "{chart}");
            click("toggle-Power", cx);
            assert!(cx.debug_bounds(chart).is_some(), "{chart}");
        }
    }

    #[gpui::test]
    fn what_has_no_sensor_has_no_chart(cx: &mut TestAppContext) {
        let (_hub, _engine, _wakes) = cx.update(fake_app);
        let (_root, cx) = cx.add_window_view(RootView::new);
        cx.simulate_resize(size(px(900.), px(1600.)));
        let mut memory = fake_memory();
        memory.power_watts = None;
        memory.power = SensorSamples::default();
        cx.update(|_, cx| {
            let hub = cx.global::<Hub>().clone();
            hub.set_live(false, cx);
            hub.show_one(memory, cx);
            hub.show_one(fake_gpus(), cx);
        });
        show(Page::Memory, cx);
        assert!(cx.debug_bounds("memory-breakdown").is_some());
        assert!(cx.debug_bounds("MemoryPower").is_none());
        assert!(cx.debug_bounds("toggle-Power").is_none());
        show(Page::Gpu, cx);
        assert!(cx.debug_bounds("GpuPower").is_some());
        click("gpu-1", cx);
        assert!(cx.debug_bounds("GpuPower").is_none());
        assert!(cx.debug_bounds("toggle-Power").is_none());
    }

    #[gpui::test]
    fn at_a_moment_without_recordings_it_is_empty(cx: &mut TestAppContext) {
        let (hub, _engine, wakes) = cx.update(fake_app);
        let chart = cx.update(|cx| cx.new(PowerChart::<cpu::CpuPower>::new));
        cx.update(|cx| hub.deliver_next(&wakes, cx));
        let current = |cx: &mut TestAppContext| {
            chart.read_with(cx, |chart, cx| chart.source.power(cx)?.current)
        };
        assert_eq!(current(cx), Some(28.));
        assert_eq!(hub.subscriber_count::<CpuSnapshot>(), 1);
        cx.update(|cx| {
            TimeMachine::global(cx).update(cx, |machine, cx| machine.go_to(Timestamp(1), cx));
        });
        cx.run_until_parked();
        assert_eq!(current(cx), None);
        cx.update(|cx| {
            TimeMachine::global(cx).update(cx, |machine, cx| machine.go_live(cx));
        });
    }
}
