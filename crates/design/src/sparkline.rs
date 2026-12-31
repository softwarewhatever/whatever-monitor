use std::{rc::Rc, sync::Arc, time::Instant};

use gpui::{
    App, Bounds, ContentMask, ElementId, Hsla, IntoElement, MouseMoveEvent, Pixels, RenderOnce,
    SharedString, Window, canvas, div, point, prelude::*, px,
};
use gpui_m3::{Theme, theme::alpha};

use crate::{
    ChartStyle, Grid,
    glide::is_smooth,
    pace::redraw_after,
    plot_cache::{self, ChartStrip},
    plot_paint::{
        Geometry, levels, paint_bars, paint_dots, paint_line, paint_rows, paint_spot,
        paint_spot_dot,
    },
    readout::{Hover, Reading, Readout},
};

/// Room above 100% and below 0% for the lines and dots that sit there.
pub(crate) const MARGIN: Pixels = px(3.);

/// What to call something that is counted in samples.
type AgeLabel = Rc<dyn Fn(usize) -> SharedString>;

/// One line of a [`Sparkline`], from 0 to 100, mostly percentages. `None` samples break it.
#[derive(Clone)]
pub struct Series {
    pub(crate) samples: Arc<[Option<f32>]>,
    pub(crate) color: Hsla,
    /// Of the line. What fills a place of its own needs none.
    pub(crate) opacity: f32,
    pub(crate) width: Pixels,
    pub(crate) dot_radius: Pixels,
    pub(crate) filled: bool,
    name: SharedString,
    value_label: Rc<dyn Fn(f32) -> SharedString>,
    pub(crate) is_beside: bool,
}

impl Series {
    /// A strong line over a filled area, for a chart's only or main series.
    pub fn area(samples: Arc<[Option<f32>]>, color: Hsla) -> Self {
        Self {
            samples,
            color,
            opacity: 1.,
            width: px(2.),
            dot_radius: px(3.),
            filled: true,
            name: SharedString::default(),
            value_label: Rc::new(|value| format!("{value:.0}%").into()),
            is_beside: false,
        }
    }

    /// Like [`Series::area`], but finer, for a small chart.
    pub fn small_area(samples: Arc<[Option<f32>]>, color: Hsla) -> Self {
        Self {
            width: px(1.5),
            dot_radius: px(2.),
            ..Self::area(samples, color)
        }
    }

    /// Like [`Series::line`], but finer, for a small chart.
    pub fn small_line(samples: Arc<[Option<f32>]>, color: Hsla) -> Self {
        Self {
            filled: false,
            ..Self::small_area(samples, color)
        }
    }

    /// One of a few lines that are told apart by their color. A filled area would hide the others.
    pub fn line(samples: Arc<[Option<f32>]>, color: Hsla) -> Self {
        Self {
            dot_radius: px(2.5),
            filled: false,
            ..Self::area(samples, color)
        }
    }

    /// A thin translucent line, for one of many that are read as a group: where lines gather, the
    /// color builds up.
    pub fn faint(samples: Arc<[Option<f32>]>, color: Hsla) -> Self {
        Self {
            opacity: 0.45,
            width: px(1.5),
            dot_radius: px(1.75),
            filled: false,
            ..Self::area(samples, color)
        }
    }

    /// What it is called under the pointer, and how its values are written there. They go from 0 to
    /// 100, as those that are drawn.
    pub fn named(
        mut self,
        name: impl Into<SharedString>,
        value_label: impl Fn(f32) -> SharedString + 'static,
    ) -> Self {
        self.name = name.into();
        self.value_label = Rc::new(value_label);
        self
    }

    /// Says that it is not of the same kind as the main lines, so it has the axis at the right. It is
    /// then drawn as a line over what the others are.
    pub fn beside(mut self) -> Self {
        self.is_beside = true;
        self
    }

    pub(crate) fn line_color(&self) -> Hsla {
        alpha(self.color, self.opacity)
    }

    /// The one that `age` others came after.
    pub(crate) fn sample(&self, age: usize) -> Option<f32> {
        self.samples[self.samples.len().checked_sub(age + 1)?]
    }

    pub(crate) fn look(&self, style: ChartStyle) -> Look {
        match style {
            ChartStyle::Line => Look::Line { filled: false },
            ChartStyle::Area => Look::Line {
                filled: !self.is_beside,
            },
            ChartStyle::Bars | ChartStyle::Stacked if !self.is_beside => Look::Bars,
            ChartStyle::Bars | ChartStyle::Stacked => Look::Line { filled: false },
            ChartStyle::Steps => Look::Steps {
                filled: self.filled,
            },
            ChartStyle::Dense => Look::Row,
            ChartStyle::Automatic => Look::Line {
                filled: self.filled,
            },
        }
    }
}

/// How a line is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Look {
    Line { filled: bool },
    Steps { filled: bool },
    Bars,
    Row,
}

/// Lines of a [`Sparkline`] that get their samples together, as those of one collector do.
#[derive(Clone)]
pub struct Track {
    name: SharedString,
    series: Vec<Series>,
    end: u64,
}

impl Track {
    /// All series share the same time slots. `end` counts every slot ever added, so the chart
    /// knows how far to slide even once they are full. `name` tells it from the other tracks of the
    /// chart, also when some come and go.
    pub fn new(
        name: impl Into<SharedString>,
        series: impl IntoIterator<Item = Series>,
        end: u64,
    ) -> Self {
        Self {
            name: name.into(),
            series: series.into_iter().collect(),
            end,
        }
    }
}

/// A chart that scrolls in from the right.
///
/// The samples themselves are never animated: the whole drawing slides left at a constant speed,
/// and each new sample starts beyond the right edge, where it is clipped.
#[derive(IntoElement)]
pub struct Sparkline {
    id: ElementId,
    tracks: Vec<Track>,
    capacity: usize,
    style: ChartStyle,
    dots: bool,
    grid: Option<Grid>,
    slides: bool,
    time_label: Option<AgeLabel>,
}

impl Sparkline {
    /// `capacity` is the most samples a series can hold. The tracks must all have as much time
    /// between their samples. Each one slides when its own samples arrive.
    pub fn new(
        id: impl Into<ElementId>,
        tracks: impl IntoIterator<Item = Track>,
        capacity: usize,
    ) -> Self {
        Self {
            id: id.into(),
            tracks: tracks.into_iter().collect(),
            capacity,
            style: ChartStyle::Automatic,
            dots: false,
            grid: None,
            slides: true,
            time_label: None,
        }
    }

    /// Automatic draws each line as it was made: [filled](Series::area) or [not](Series::line).
    pub fn style(mut self, style: ChartStyle) -> Self {
        self.style = style;
        self
    }

    /// Marks each measured sample, as opposed to the line drawn between them.
    pub fn dots(mut self, dots: bool) -> Self {
        self.dots = dots;
        self
    }

    pub fn grid(mut self, grid: Option<Grid>) -> Self {
        self.grid = grid;
        self
    }

    /// Says what was measured under the pointer. `time_label` gets how many samples ago that was. The
    /// series need [names](Series::named).
    pub fn readout(mut self, time_label: impl Fn(usize) -> SharedString + 'static) -> Self {
        self.time_label = Some(Rc::new(time_label));
        self
    }

    /// Moves on at once with each sample, without a frame in between. For a chart so narrow that a
    /// sample is about a pixel, where sliding could not be seen.
    pub fn still(mut self) -> Self {
        self.slides = false;
        self
    }
}

impl RenderOnce for Sparkline {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let smooth = is_smooth(cx);
        let slides = self.slides;
        let id = Arc::new(self.id);
        let mut speeds = Vec::new();
        let tracks: Vec<_> = self
            .tracks
            .into_iter()
            .map(|track| {
                let id = ElementId::NamedChild(id.clone(), track.name);
                let (pending, speed) = if slides && smooth {
                    scroll(id, track.end, window, cx)
                } else {
                    (0., 0.)
                };
                speeds.push(speed);
                (track.series, pending)
            })
            .collect();
        let strip = window.use_keyed_state(
            ElementId::NamedChild(id.clone(), "strip".into()),
            cx,
            |_, _| ChartStrip::default(),
        );
        let style = self.style;
        let fills_slots = matches!(
            style,
            ChartStyle::Bars | ChartStyle::Stacked | ChartStyle::Steps | ChartStyle::Dense
        );
        // The oldest samples stay beyond the left edge, so no gap opens there while sliding.
        let steps = self.capacity as f32 - 1. - Scroll::MAX_PENDING;
        let geometry = move |plot, pending| Geometry {
            plot,
            steps,
            pending,
            fills_slots,
        };
        // The tracks move apart by less than a sample, so one says which it is for all.
        let first_pending = tracks.first().map_or(0., |(_, pending)| *pending);

        let hover = self.time_label.is_some().then(|| {
            let id = ElementId::NamedChild(id.clone(), "hover".into());
            window.use_keyed_state(id, cx, |_, _| Hover::default())
        });
        let spot = hover.as_ref().and_then(|hover| {
            let Hover { pointer, plot } = *hover.read(cx);
            let geometry = geometry(plot, first_pending);
            let age = geometry.age_at(pointer?.x);
            Some((geometry, age))
        });
        let readout = spot.zip(self.time_label).map(|((geometry, age), label)| {
            let lines = tracks.iter().flat_map(|(series, _)| series);
            let readings = lines.filter_map(|series| {
                let value = series.sample(age)?;
                Some(Reading {
                    color: series.color,
                    name: series.name.clone(),
                    value: (series.value_label)(value),
                    height: value,
                })
            });
            let x = geometry.x(age).min(geometry.plot.right());
            Readout {
                at: point(x, geometry.plot.top()),
                chart: geometry.plot,
                time: label(age),
                readings: readings.collect(),
            }
        });

        let spot = spot.map(|(_, age)| age);
        let spot_color = Theme::of(cx).on_surface;
        let (dots, grid) = (self.dots, self.grid);
        let painted = hover.clone();
        let chart = canvas(
            |_, _, _| {},
            move |bounds, (), window, cx| {
                // One of many charts may be scrolled out of sight.
                if !bounds.intersects(&window.content_mask().bounds) {
                    return;
                }
                let is_dense = style == ChartStyle::Dense;
                let plot = match &grid {
                    Some(grid) => grid.paint(bounds, steps, !is_dense, window, cx),
                    None => plot(bounds),
                };
                if let Some(hover) = &painted {
                    hover.update(cx, |hover, _| hover.plot = plot);
                }
                // Keeps the samples that wait beyond either side out of the labels.
                let visible = Bounds::from_corners(
                    point(plot.left(), plot.top() - MARGIN),
                    point(plot.right(), plot.bottom() + MARGIN),
                );
                let phases = plot_cache::phase_count(slides, smooth, window.scale_factor());
                window.with_content_mask(Some(ContentMask { bounds: visible }), |window| {
                    let painted = plot_cache::paint_cached(
                        &strip,
                        &tracks,
                        plot,
                        steps,
                        fills_slots,
                        Scroll::MAX_PENDING,
                        slides,
                        phases,
                        style,
                        dots,
                        spot,
                        spot_color,
                        window,
                        cx,
                    );
                    if !painted {
                        let lines: Vec<_> = tracks
                            .iter()
                            .flat_map(|(series, pending)| {
                                let geometry = geometry(plot, *pending);
                                series.iter().map(move |line| (line, geometry))
                            })
                            .collect();
                        paint(&lines, style, dots, spot, spot_color, window);
                    }
                });
                // Only when visible, and not before one of them is drawn elsewhere.
                let next = tracks
                    .iter()
                    .zip(&speeds)
                    .filter(|((_, pending), _)| *pending > 0.)
                    .map(|((_, pending), speed)| {
                        plot_cache::until_moved(
                            plot,
                            steps,
                            *pending,
                            Scroll::MAX_PENDING,
                            *speed,
                            phases,
                            window.scale_factor(),
                        )
                    })
                    .min();
                if let Some(next) = next {
                    redraw_after(next, window, cx);
                }
            },
        )
        .size_full();
        let Some(hover) = hover else {
            return div().size_full().overflow_hidden().child(chart);
        };
        let (moved, left, pressed) = (hover.clone(), hover.clone(), hover);
        div().size_full().child(
            div()
                .id(ElementId::NamedChild(id, "plot".into()))
                .size_full()
                .overflow_hidden()
                .on_mouse_move(move |event: &MouseMoveEvent, _, cx| {
                    moved.update(cx, |hover, cx| {
                        let geometry = geometry(hover.plot, first_pending);
                        let before = hover.pointer.map(|before| geometry.age_at(before.x));
                        hover.pointer = Some(event.position);
                        if before != Some(geometry.age_at(event.position.x)) {
                            cx.notify();
                        }
                    });
                })
                .on_hover(move |is_over, _, cx| {
                    if !is_over {
                        clear(&left, cx);
                    }
                })
                // A menu opens there.
                .on_any_mouse_down(move |_, _, cx| clear(&pressed, cx))
                .child(chart)
                .children(readout),
        )
    }
}

pub(crate) fn clear(hover: &gpui::Entity<Hover>, cx: &mut App) {
    hover.update(cx, |hover, cx| {
        if hover.pointer.take().is_some() {
            cx.notify();
        }
    });
}

fn paint(
    lines: &[(&Series, Geometry)],
    style: ChartStyle,
    dots: bool,
    spot: Option<usize>,
    spot_color: Hsla,
    window: &mut Window,
) {
    if style == ChartStyle::Dense {
        paint_rows(lines, window);
    }
    let bars = lines
        .iter()
        .filter(|(line, _)| line.look(style) == Look::Bars);
    paint_bars(&bars.copied().collect::<Vec<_>>(), window);
    if let (Some(age), Some((_, geometry))) = (spot, lines.first()) {
        paint_spot(geometry, age, spot_color, window);
    }
    for (series, geometry) in lines {
        let has_dots = match series.look(style) {
            Look::Line { filled } => {
                let runs = geometry.runs(&series.samples);
                for run in &runs {
                    paint_line(series, filled, run, geometry.plot, window);
                }
                if dots {
                    paint_dots(series, &runs, geometry.plot, window);
                }
                true
            }
            Look::Steps { filled } => {
                for run in geometry.runs(&series.samples) {
                    let levels = levels(&run, geometry.step());
                    paint_line(series, filled, &levels, geometry.plot, window);
                }
                false
            }
            Look::Bars | Look::Row => false,
        };
        if let Some(age) = spot.filter(|_| has_dots) {
            paint_spot_dot(series, geometry, age, window);
        }
    }
}

/// The part of `area` that goes from 0% to 100%.
pub(crate) fn plot(area: Bounds<Pixels>) -> Bounds<Pixels> {
    Bounds::from_corners(
        point(area.left(), area.top() + MARGIN),
        point(area.right(), area.bottom() - MARGIN),
    )
}

/// How far the chart still has to slide, in samples, to bring the newest one to the right edge.
#[derive(Debug, Clone, Copy)]
struct Scroll {
    end: u64,
    pending: f32,
    since: Instant,
}

impl Scroll {
    /// Seconds to absorb what is pending. Slightly longer than the one second between samples: the
    /// chart then stays about a tenth of a sample behind, so one arriving late never stops it.
    const DURATION: f32 = 1.1;
    const MAX_PENDING: f32 = 2.;

    fn at_rest(end: u64, now: Instant) -> Self {
        Self {
            end,
            pending: 0.,
            since: now,
        }
    }

    fn update(&mut self, end: u64, now: Instant) -> f32 {
        let elapsed = now.duration_since(self.since).as_secs_f32();
        let pending = self.pending * (1. - elapsed / Self::DURATION).max(0.);
        if end == self.end {
            return pending;
        }
        let added = end.saturating_sub(self.end) as f32;
        *self = Self {
            end,
            pending: (pending + added).min(Self::MAX_PENDING),
            since: now,
        };
        self.pending
    }

    /// In samples per second, until nothing is pending.
    fn speed(&self) -> f32 {
        self.pending / Self::DURATION
    }
}

/// How many samples are pending, and how many of them slide in per second.
fn scroll(id: ElementId, end: u64, window: &mut Window, cx: &mut App) -> (f32, f32) {
    let now = Instant::now();
    let state = window.use_keyed_state(id, cx, |_, _| Scroll::at_rest(end, now));
    state.update(cx, |scroll, _| (scroll.update(end, now), scroll.speed()))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use gpui::{Context, Entity, Modifiers, Render, TestAppContext, rgb, size};

    use super::*;
    use crate::ChartClass;

    #[test]
    fn what_has_its_own_axis_stays_a_line_over_bars() {
        let series = Series::area([Some(1.)].into(), Hsla::default());
        let beside = series.clone().beside();
        assert_eq!(series.look(ChartStyle::Bars), Look::Bars);
        assert_eq!(series.look(ChartStyle::Area), Look::Line { filled: true });
        for style in [ChartStyle::Bars, ChartStyle::Area] {
            assert_eq!(beside.look(style), Look::Line { filled: false });
        }
    }

    struct Chart {
        style: ChartStyle,
        samples: Vec<Option<f32>>,
    }

    impl Render for Chart {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let color = rgb(0xff0000).into();
            let line = |samples: Vec<Option<f32>>| {
                Series::area(samples.into(), color).named("Usage", |value| value.to_string().into())
            };
            let other = line(self.samples.iter().rev().copied().collect()).beside();
            let series = [line(self.samples.clone()), other];
            let chart = Sparkline::new("chart", [Track::new("a", series, 60)], 60)
                .style(self.style)
                .dots(true)
                .readout(|age| age.to_string().into());
            div().size_full().child(chart)
        }
    }

    fn open(cx: &mut TestAppContext) -> (Entity<Chart>, &mut gpui::VisualTestContext) {
        cx.update(crate::init);
        let (chart, cx) = cx.add_window_view(|_, _| Chart {
            style: ChartStyle::Automatic,
            samples: (0..60).map(|it| (it != 30).then_some(it as f32)).collect(),
        });
        cx.simulate_resize(size(px(600.), px(300.)));
        (chart, cx)
    }

    #[gpui::test]
    fn every_style_is_drawn_and_read_under_the_pointer(cx: &mut TestAppContext) {
        let (chart, cx) = open(cx);
        for style in ChartClass::Values
            .styles()
            .iter()
            .chain(&[ChartStyle::Stacked])
        {
            chart.update(cx, |chart, cx| {
                chart.style = *style;
                cx.notify();
            });
            cx.run_until_parked();
            assert!(cx.debug_bounds("readout").is_none(), "{style:?}");
            for x in [5., 300., 595.] {
                cx.simulate_mouse_move(point(px(x), px(150.)), None, Modifiers::default());
                cx.run_until_parked();
                let card = cx.debug_bounds("readout").expect("a card");
                assert!(
                    card.left() >= px(0.) && card.right() <= px(600.),
                    "{card:?}"
                );
            }
            let spot = point(px(300.), px(150.));
            cx.simulate_click(spot, Modifiers::default());
            cx.run_until_parked();
            assert!(cx.debug_bounds("readout").is_none(), "a menu may open");
        }
    }

    #[gpui::test]
    fn a_chart_out_of_sight_is_not_redrawn(cx: &mut TestAppContext) {
        struct ScrolledChart {
            end: u64,
            offset_y: Pixels,
        }

        impl Render for ScrolledChart {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let samples: Arc<[Option<f32>]> = (0..60).map(|i| Some(i as f32)).collect();
                let track =
                    Track::new("a", [Series::area(samples, rgb(0x3f8f86).into())], self.end);
                div().size_full().overflow_hidden().child(
                    div()
                        .mt(self.offset_y)
                        .w(px(300.))
                        .h(px(120.))
                        .child(Sparkline::new("offscreen", [track], 60)),
                )
            }
        }

        cx.update(crate::init);
        let (view, cx) = cx.add_window_view(|_, _| ScrolledChart {
            end: 60,
            offset_y: px(600.),
        });
        cx.simulate_resize(size(px(400.), px(200.)));
        cx.run_until_parked();
        assert_eq!(cx.update(|_, cx| crate::pace::waiting(cx)), 0);

        // It gets a sample while it is still scrolled out of sight.
        view.update(cx, |view, cx| {
            view.end = 61;
            cx.notify();
        });
        cx.run_until_parked();
        assert_eq!(cx.update(|_, cx| crate::pace::waiting(cx)), 0);

        // Once it is in sight, it slides.
        view.update(cx, |view, cx| {
            view.offset_y = px(0.);
            view.end = 62;
            cx.notify();
        });
        cx.run_until_parked();
        assert_eq!(cx.update(|_, cx| crate::pace::waiting(cx)), 1);
    }

    #[test]
    fn slides_at_a_steady_speed_despite_irregular_samples() {
        let start = Instant::now();
        // Milliseconds at which each sample arrives: up to 40 ms early or late.
        let arrivals = [0, 1000, 2040, 3000, 3970, 5010, 6030, 7000, 8000];
        let mut scroll = Scroll::at_rest(0, start);
        let mut previous = None;
        for frame in 0..8000 / 8 {
            let millis = frame * 8;
            let end = arrivals.iter().filter(|&&at| at <= millis).count() as u64;
            let pending = scroll.update(end, start + Duration::from_millis(millis));
            // Position along the endless strip of samples, in samples.
            let position = end as f32 - pending;
            if let Some(previous) = previous.replace(position).filter(|_| millis > 2000) {
                let speed = (position - previous) / 0.008;
                assert!((0.9..1.1).contains(&speed), "{speed} at {millis} ms");
            }
        }
    }

    #[test]
    fn comes_to_rest_without_new_samples() {
        let start = Instant::now();
        let mut scroll = Scroll::at_rest(5, start);
        assert_eq!(scroll.update(6, start), 1.);
        assert_eq!(scroll.update(6, start + Duration::from_secs(2)), 0.);
        // A long absence never pushes the chart further than the hidden samples can cover.
        assert_eq!(
            scroll.update(500, start + Duration::from_secs(3)),
            Scroll::MAX_PENDING
        );
    }
}
