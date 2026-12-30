//! The chart of how hot a part of the machine is or was. It is apart from the main chart of its page,
//! unless it is chosen to be [beside](super::chart::Beside) its lines.

use gpui::{
    App, Context, Entity, IntoElement, Pixels, Render, Size, StyleRefinement, Subscription, Window,
    prelude::*,
};
use monitor_core::SensorSamples;
use monitor_design::{ChartClass, ChartStyle, ClickMenu, Series, Theme};

use super::{
    chart::{Axes, Legend, MIN_CHART_HEIGHT, TEMPERATURE, ValueAxis, history_chart},
    page::adaptive,
};
use crate::{
    config::{AppConfig, ChartConfig},
    format,
    hub::ChartClock,
};

/// The part of the machine that a [`TemperatureChart`] is about, with its subscriptions.
pub trait TemperatureSource: Sized + 'static {
    /// Unique, also for tests.
    const NAME: &'static str;
    /// From one sample to the next, as it is measured.
    const SECONDS: usize = 1;

    fn new(cx: &mut Context<TemperatureChart<Self>>) -> Self;

    /// Of the page it is on.
    fn config(app: &AppConfig) -> ChartConfig;

    /// Its own, unlike the rest of the config.
    fn style(app: &mut AppConfig) -> &mut ChartStyle;

    /// Of the snapshot that the temperatures are from.
    fn clock(&self, cx: &App) -> ChartClock;

    /// The recent temperatures and the current one. `None` if there is nothing to show them of.
    fn temperatures(&self, cx: &App) -> Option<(SensorSamples, Option<f32>)>;
}

/// It is redrawn on every frame while it slides, so it is a view of its own. Show it with
/// [`TemperatureChart::element`].
pub struct TemperatureChart<S> {
    source: S,
    _config: Subscription,
}

impl<S: TemperatureSource> TemperatureChart<S> {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            source: S::new(cx),
            _config: cx.observe_global::<AppConfig>(|_, cx| cx.notify()),
        }
    }

    /// Takes little of the page, unless it is `alone` there, without the main chart.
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
        let (series, current) = match self.source.temperatures(cx) {
            Some((SensorSamples { samples, end }, current)) => (
                {
                    let series = Series::area(samples, color)
                        .named(TEMPERATURE, |value| ValueAxis::CELSIUS.reading(value));
                    Some((vec![series], end))
                },
                current,
            ),
            None => (None, None),
        };
        let legend = vec![(TEMPERATURE.into(), format::celsius(current), color)];
        let legend = Legend::render(legend, size.width, cx);
        let axes = Axes::new(ValueAxis::CELSIUS, S::SECONDS, self.source.clock(cx));
        let chart = history_chart(series, Some(legend), config, axes, style, cx);
        ClickMenu::new(S::NAME, chart, []).styles(ChartClass::Values, style, |style, cx| {
            AppConfig::update(cx, |app| *S::style(app) = style);
        })
    }
}

impl<S: TemperatureSource> Render for TemperatureChart<S> {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        super::testing::count_render(S::NAME);
        adaptive(cx, Self::content)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use gpui::{TestAppContext, VisualTestContext, px, size};
    use monitor_core::{SsdSnapshot, Timestamp};

    use super::*;
    use crate::{
        layout::Page,
        time_machine::TimeMachine,
        views::{
            RootView, disks,
            testing::{click, fake_app},
        },
    };

    const PAGES: [(Page, &str, &str); 3] = [
        (Page::Cpu, "CpuTemperature", "CpuChart"),
        (Page::Gpu, "GpuTemperature", "GpuChart"),
        (Page::Disks, "DiskTemperature", "DiskChart"),
    ];

    fn shown(app: &AppConfig, page: Page) -> bool {
        match page {
            Page::Cpu => app.cpu.temperature,
            Page::Gpu => app.gpu.temperature,
            Page::Disks => app.disks.temperature,
            _ => unreachable!("it has no temperature"),
        }
    }

    fn show(page: Page, cx: &mut VisualTestContext) {
        cx.update(|_, cx| AppConfig::update(cx, |app| app.layout.show_alone(page)));
        cx.run_until_parked();
    }

    #[gpui::test]
    fn each_page_can_hide_it_apart_from_the_main_chart(cx: &mut TestAppContext) {
        let (hub, _engine, wakes) = cx.update(fake_app);
        // It would be another chart that the grid is for.
        cx.update(|cx| {
            AppConfig::update(cx, |app| (app.cpu.power, app.gpu.power) = (false, false));
        });
        let (_root, cx) = cx.add_window_view(RootView::new);
        cx.simulate_resize(size(px(900.), px(1400.)));
        for (page, chart, main) in PAGES {
            show(page, cx);
            for _ in 0..if page == Page::Disks { 2 } else { 1 } {
                cx.update(|_, cx| hub.deliver_next(&wakes, cx));
            }
            cx.run_until_parked();
            let height = |chart, cx: &mut VisualTestContext| {
                cx.debug_bounds(chart).map(|bounds| bounds.size.height)
            };
            let beside_main = height(chart, cx).expect(chart);
            assert!(height(main, cx).unwrap() > beside_main, "{main}");

            click("toggle-Chart", cx);
            assert!(height(main, cx).is_none(), "{main}");
            assert!(height(chart, cx).unwrap() > beside_main, "it takes over");
            assert!(cx.debug_bounds("toggle-Grid").is_some(), "still of use");

            click("toggle-Temperature", cx);
            assert!(!cx.update(|_, cx| shown(cx.global::<AppConfig>(), page)));
            assert!(height(chart, cx).is_none(), "{chart}");
            assert!(cx.debug_bounds("toggle-Grid").is_none(), "of no use now");

            click("toggle-Temperature", cx);
            assert!(height(chart, cx).is_some(), "{chart}");
        }
    }

    #[gpui::test]
    fn what_has_no_sensor_has_no_chart(cx: &mut TestAppContext) {
        let (hub, _engine, wakes) = cx.update(fake_app);
        cx.update(|cx| AppConfig::update(cx, |app| app.layout.show_alone(Page::Gpu)));
        let (_root, cx) = cx.add_window_view(RootView::new);
        for (page, chooser, chart) in [
            (Page::Gpu, "gpu-1", "GpuTemperature"),
            (Page::Disks, "disk-sda", "DiskTemperature"),
        ] {
            show(page, cx);
            for _ in 0..if page == Page::Disks { 2 } else { 1 } {
                cx.update(|_, cx| hub.deliver_next(&wakes, cx));
            }
            cx.run_until_parked();
            assert!(cx.debug_bounds(chart).is_some(), "{chart}");
            click(chooser, cx);
            assert!(cx.debug_bounds(chart).is_none(), "{chart}");
            assert!(cx.debug_bounds("toggle-Temperature").is_none());
        }
    }

    #[gpui::test]
    fn at_a_moment_without_recordings_it_is_empty(cx: &mut TestAppContext) {
        let (hub, _engine, wakes) = cx.update(fake_app);
        let chart = cx.update(|cx| cx.new(TemperatureChart::<disks::DiskTemperature>::new));
        for _ in 0..2 {
            cx.update(|cx| hub.deliver_next(&wakes, cx));
        }
        let current = |cx: &mut TestAppContext| {
            chart.read_with(cx, |chart, cx| {
                let (_, current) = chart.source.temperatures(cx)?;
                current
            })
        };
        assert_eq!(current(cx), Some(30.));
        cx.update(|cx| {
            TimeMachine::global(cx).update(cx, |machine, cx| machine.go_to(Timestamp(1), cx));
        });
        cx.run_until_parked();
        assert_eq!(current(cx), None);
        cx.update(|cx| {
            TimeMachine::global(cx).update(cx, |machine, cx| machine.go_live(cx));
        });
    }

    #[test]
    fn the_ages_of_the_disk_chart_match_its_samples() {
        let seconds = disks::DiskTemperature::SECONDS;
        assert_eq!(SsdSnapshot::EVERY, Duration::from_secs(seconds as u64));
        let axes = Axes::new(ValueAxis::CELSIUS, seconds, ChartClock::default());
        assert_eq!(axes.every() * axes.seconds, 60, "a line for each minute");
    }
}
