use std::{sync::Arc, time::Instant};

use gpui::{
    App, Bounds, ContentMask, ElementId, Hsla, IntoElement, PathBuilder, Pixels, Point, RenderOnce,
    SharedString, Window, canvas, div, point, prelude::*, px,
};
use gpui_m3::theme::alpha;

use crate::{Grid, glide::is_smooth};

/// Room above 100% and below 0% for the lines and dots that sit there.
const MARGIN: Pixels = px(3.);

/// One line of a [`Sparkline`], from 0 to 100, mostly percentages. `None` samples break it.
#[derive(Clone)]
pub struct Series {
    samples: Arc<[Option<f32>]>,
    color: Hsla,
    width: Pixels,
    dot_radius: Pixels,
    filled: bool,
}

impl Series {
    /// A strong line over a filled area, for a chart's only or main series.
    pub fn area(samples: Arc<[Option<f32>]>, color: Hsla) -> Self {
        Self {
            samples,
            color,
            width: px(2.),
            dot_radius: px(3.),
            filled: true,
        }
    }

    /// Like [`Series::area`], but finer, for a small chart.
    pub fn small_area(samples: Arc<[Option<f32>]>, color: Hsla) -> Self {
        Self {
            width: px(1.5),
            dot_radius: px(1.75),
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
            samples,
            color: alpha(color, 0.45),
            width: px(1.5),
            dot_radius: px(1.75),
            filled: false,
        }
    }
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

/// A line chart that scrolls in from the right.
///
/// The samples themselves are never animated: the whole drawing slides left at a constant speed,
/// and each new sample starts beyond the right edge, where it is clipped.
#[derive(IntoElement)]
pub struct Sparkline {
    id: ElementId,
    tracks: Vec<Track>,
    capacity: usize,
    dots: bool,
    grid: Option<Grid>,
    slides: bool,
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
            dots: false,
            grid: None,
            slides: true,
        }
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

    /// Moves on at once with each sample, without a frame in between. For a chart so narrow that a
    /// sample is about a pixel, where sliding could not be seen.
    pub fn still(mut self) -> Self {
        self.slides = false;
        self
    }
}

impl RenderOnce for Sparkline {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let tracks: Vec<_> = self
            .tracks
            .into_iter()
            .map(|track| {
                let id = ElementId::NamedChild(Arc::new(self.id.clone()), track.name);
                let pending = if self.slides {
                    scroll(id, track.end, window, cx)
                } else {
                    0.
                };
                (track.series, pending)
            })
            .collect();
        // The oldest samples stay beyond the left edge, so no gap opens there while sliding.
        let steps = self.capacity as f32 - 1. - Scroll::MAX_PENDING;
        let chart = canvas(
            |_, _, _| {},
            move |bounds, (), window, cx| {
                // One of many charts may be scrolled out of sight.
                if !bounds.intersects(&window.content_mask().bounds) {
                    return;
                }
                let plot = match &self.grid {
                    Some(grid) => grid.paint(bounds, steps, window, cx),
                    None => plot(bounds),
                };
                // Keeps the samples that wait beyond either side out of the labels.
                let visible = Bounds::from_corners(
                    point(plot.left(), plot.top() - MARGIN),
                    point(plot.right(), plot.bottom() + MARGIN),
                );
                window.with_content_mask(Some(ContentMask { bounds: visible }), |window| {
                    let lines = tracks.iter().flat_map(|(series, pending)| {
                        series.iter().map(move |line| (line, *pending))
                    });
                    for (series, pending) in lines {
                        let runs = runs(&series.samples, pending, steps, plot);
                        for run in &runs {
                            paint_line(series, run, plot.bottom(), window);
                        }
                        if self.dots {
                            paint_dots(series, &runs, window);
                        }
                    }
                });
            },
        )
        .size_full();
        div().size_full().overflow_hidden().child(chart)
    }
}

/// The part of `area` that goes from 0% to 100%.
pub(crate) fn plot(area: Bounds<Pixels>) -> Bounds<Pixels> {
    Bounds::from_corners(
        point(area.left(), area.top() + MARGIN),
        point(area.right(), area.bottom() - MARGIN),
    )
}

fn paint_line(series: &Series, run: &[Point<Pixels>], bottom: Pixels, window: &mut Window) {
    let [first, rest @ ..] = run else { return };
    let Some(last) = rest.last() else { return };

    if series.filled {
        let mut area = PathBuilder::fill();
        area.move_to(point(first.x, bottom));
        for &position in run {
            area.line_to(position);
        }
        area.line_to(point(last.x, bottom));
        area.close();
        if let Ok(path) = area.build() {
            window.paint_path(path, alpha(series.color, 0.16));
        }
    }

    let mut stroke = PathBuilder::stroke(series.width);
    stroke.move_to(*first);
    for &position in rest {
        stroke.line_to(position);
    }
    if let Ok(path) = stroke.build() {
        window.paint_path(path, series.color);
    }
}

/// Paints all of a series' dots as one path. Rounded quads would be simpler, but GPUI snaps those
/// to whole pixels, which makes them tremble against the sliding line.
///
/// Merging the dots of every series into a single path measured no faster than one path each.
fn paint_dots(series: &Series, runs: &[Vec<Point<Pixels>>], window: &mut Window) {
    let mut dots = PathBuilder::fill();
    for &center in runs.iter().flatten() {
        if series.dot_radius < px(2.) {
            add_octagon(&mut dots, center, series.dot_radius);
        } else {
            add_circle(&mut dots, center, series.dot_radius);
        }
    }
    if let Ok(path) = dots.build() {
        window.paint_path(path, series.color);
    }
}

fn add_circle(path: &mut PathBuilder, center: Point<Pixels>, radius: Pixels) {
    let radii = point(radius, radius);
    let left = point(center.x - radius, center.y);
    let right = point(center.x + radius, center.y);
    path.move_to(left);
    path.arc_to(radii, px(0.), false, true, right);
    path.arc_to(radii, px(0.), false, true, left);
    path.close();
}

/// Looks the same as a circle at a few pixels across, for half the cost.
fn add_octagon(path: &mut PathBuilder, center: Point<Pixels>, radius: Pixels) {
    // Half the length of a side: tan(22.5°).
    let half = radius * 0.414_213_57;
    let corners = [
        (-half, -radius),
        (half, -radius),
        (radius, -half),
        (radius, half),
        (half, radius),
        (-half, radius),
        (-radius, half),
        (-radius, -half),
    ];
    path.add_polygon(
        &corners.map(|(x, y)| point(center.x + x, center.y + y)),
        true,
    );
}

/// Positions of each unbroken stretch of samples. The newest sits `pending` steps beyond the right
/// edge, and `steps` of them span the width.
fn runs(
    samples: &[Option<f32>],
    pending: f32,
    steps: f32,
    bounds: Bounds<Pixels>,
) -> Vec<Vec<Point<Pixels>>> {
    let step = bounds.size.width / steps;
    let newest = samples.len().saturating_sub(1);
    let mut runs = vec![Vec::new()];
    for (index, sample) in samples.iter().enumerate() {
        match sample {
            Some(value) => {
                let x = bounds.right() + step * (pending - (newest - index) as f32);
                let y = bounds.bottom() - bounds.size.height * (value / 100.).clamp(0., 1.);
                runs.last_mut()
                    .expect("starts with one run")
                    .push(point(x, y));
            }
            None => runs.push(Vec::new()),
        }
    }
    runs.retain(|run| !run.is_empty());
    runs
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
}

fn scroll(id: ElementId, end: u64, window: &mut Window, cx: &mut App) -> f32 {
    if !is_smooth(cx) {
        return 0.;
    }
    let now = Instant::now();
    let state = window.use_keyed_state(id, cx, |_, _| Scroll::at_rest(end, now));
    let pending = state.update(cx, |scroll, _| scroll.update(end, now));
    if pending > 0. {
        gpui_m3::motion::request_animation_frame(window);
    }
    pending
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use gpui::size;

    use super::*;

    fn bounds() -> Bounds<Pixels> {
        Bounds::new(point(px(10.), px(0.)), size(px(100.), px(50.)))
    }

    #[test]
    fn splits_at_gaps_and_aligns_to_the_right() {
        let samples = [
            Some(0.),
            Some(100.),
            None,
            Some(50.),
            None,
            Some(50.),
            Some(200.),
        ];
        assert_eq!(
            runs(&samples, 0., 10., bounds()),
            [
                vec![point(px(50.), px(50.)), point(px(60.), px(0.))],
                vec![point(px(80.), px(25.))],
                vec![point(px(100.), px(25.)), point(px(110.), px(0.))],
            ]
        );
    }

    #[test]
    fn pending_samples_wait_beyond_the_right_edge() {
        let positions = runs(&[Some(0.), Some(100.)], 1., 10., bounds());
        assert_eq!(
            positions,
            [vec![point(px(110.), px(50.)), point(px(120.), px(0.))]]
        );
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
