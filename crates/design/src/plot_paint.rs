//! Draws the lines of a [`Sparkline`](crate::Sparkline) in each of its styles.
//!
//! Everything is a path. Quads would be simpler, but GPUI snaps those to whole pixels, which makes
//! them tremble while the chart slides.

use std::f32::consts::FRAC_1_SQRT_2;

use gpui::{
    Bounds, FillOptions, FillRule, Hsla, LineJoin, PathBuilder, PathStyle, Pixels, Point,
    StrokeOptions, Window, fill, point, px, size,
};
use gpui_m3::theme::alpha;

use crate::sparkline::Series;

fn non_zero_fill() -> PathBuilder {
    PathBuilder::fill().with_style(PathStyle::Fill(FillOptions {
        fill_rule: FillRule::NonZero,
    }))
}

/// The subslice of an x-sorted `run` whose segments can intersect `[left, right]`, keeping one
/// neighbor outside each edge so slopes entering or leaving the plot stay exact.
fn visible_run(run: &[Point<Pixels>], left: Pixels, right: Pixels) -> &[Point<Pixels>] {
    let first = run.partition_point(|pt| pt.x < left).saturating_sub(1);
    let end = (run.partition_point(|pt| pt.x <= right) + 1).min(run.len());
    if first >= end { &[] } else { &run[first..end] }
}

/// Where samples are, by their age: how many came after them.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Geometry {
    pub plot: Bounds<Pixels>,
    /// How many samples span the width.
    pub steps: f32,
    /// How many samples the newest is still beyond where it belongs.
    pub pending: f32,
    /// Whether a sample fills the time since the one before, instead of being a point at the end of
    /// it.
    pub fills_slots: bool,
}

impl Geometry {
    pub fn step(&self) -> Pixels {
        self.plot.size.width / self.steps
    }

    fn shift(&self) -> f32 {
        if self.fills_slots { 0.5 } else { 0. }
    }

    /// The middle of a slot.
    pub fn x(&self, age: usize) -> Pixels {
        self.plot.right() + self.step() * (self.pending - age as f32 - self.shift())
    }

    pub fn y(&self, value: f32) -> Pixels {
        self.plot.bottom() - self.plot.size.height * (value / 100.).clamp(0., 1.)
    }

    /// The age of the sample nearest to `x`.
    pub fn age_at(&self, x: Pixels) -> usize {
        let steps = (self.plot.right() - x) / self.step();
        let age = (self.pending + steps - self.shift()).round();
        age.clamp(0., self.steps.floor()) as usize
    }

    /// Positions of each unbroken stretch of samples.
    pub fn runs(&self, samples: &[Option<f32>]) -> Vec<Vec<Point<Pixels>>> {
        let newest = samples.len().saturating_sub(1);
        let mut runs = vec![Vec::new()];
        for (index, sample) in samples.iter().enumerate() {
            match sample {
                Some(value) => runs
                    .last_mut()
                    .expect("starts with one run")
                    .push(point(self.x(newest - index), self.y(*value))),
                None => runs.push(Vec::new()),
            }
        }
        runs.retain(|run| !run.is_empty());
        runs
    }
}

pub(crate) fn paint_line(
    series: &Series,
    filled: bool,
    run: &[Point<Pixels>],
    plot: Bounds<Pixels>,
    window: &mut Window,
) {
    let pad = series.width;
    let run = visible_run(run, plot.left() - pad, plot.right() + pad);
    let [first, rest @ ..] = run else { return };
    let Some(last) = rest.last() else { return };
    let bottom = plot.bottom();
    if filled {
        let mut area = non_zero_fill();
        area.move_to(point(first.x, bottom));
        for &position in run {
            area.line_to(position);
        }
        area.line_to(point(last.x, bottom));
        area.close();
        paint(area, alpha(series.color, 0.16), window);
    }
    let mut stroke = PathBuilder::fill().with_style(PathStyle::Stroke(StrokeOptions {
        line_width: series.width.into(),
        line_join: LineJoin::Bevel,
        ..Default::default()
    }));
    stroke.move_to(*first);
    for &position in rest {
        stroke.line_to(position);
    }
    paint(stroke, series.line_color(), window);
}

/// Turns each point into a level as wide as a slot.
pub(crate) fn levels(run: &[Point<Pixels>], step: Pixels) -> Vec<Point<Pixels>> {
    let half = step / 2.;
    let ends = run.iter().flat_map(|center| {
        [
            point(center.x - half, center.y),
            point(center.x + half, center.y),
        ]
    });
    ends.collect()
}

/// Bars of all `series`, side by side if each is wide enough to be seen. Otherwise they are in front
/// of each other, with the lower ones in front.
pub(crate) fn paint_bars(series: &[(&Series, Geometry)], window: &mut Window) {
    /// So that zero does not look like a gap.
    const MIN_HEIGHT: Pixels = px(1.5);
    const MIN_WIDTH: Pixels = px(2.);

    let Some((_, geometry)) = series.first() else {
        return;
    };
    let step = geometry.step();
    // Gaps would be all there is to see of bars this thin.
    let group = if step < px(3.) { step } else { step * 0.82 };
    let is_beside = group / series.len() as f32 >= MIN_WIDTH;
    let width = if is_beside {
        group / series.len() as f32
    } else {
        group
    };
    let value = |line: usize, age: usize| -> Option<f32> {
        let samples = &series[line].0.samples;
        samples[samples.len().checked_sub(age + 1)?]
    };
    // How many are higher at the same moment, which are to be painted before it.
    let rank = |line: usize, age: usize, value_here: f32| {
        let others = (0..series.len()).filter(|other| *other != line);
        let higher = others.filter(|other| {
            value(*other, age)
                .is_some_and(|it| it > value_here || it == value_here && *other < line)
        });
        higher.count()
    };
    let passes = if is_beside { 1 } else { series.len() };
    for pass in 0..passes {
        for (line, (series_here, geometry)) in series.iter().enumerate() {
            let mut path = non_zero_fill();
            let mut is_empty = true;
            for age in 0..series_here.samples.len() {
                let Some(value_here) = value(line, age) else {
                    continue;
                };
                if !is_beside && rank(line, age, value_here) != pass {
                    continue;
                }
                let left = geometry.x(age) - group / 2.;
                let left = if is_beside {
                    left + width * line as f32
                } else {
                    left
                };
                let gap = if is_beside && series.len() > 1 {
                    px(0.5)
                } else {
                    px(0.)
                };
                let bar_width = width - gap;
                if left + bar_width < geometry.plot.left() || left > geometry.plot.right() {
                    continue;
                }
                let bottom = geometry.plot.bottom();
                let top = geometry.y(value_here).min(bottom - MIN_HEIGHT);
                let bar = Bounds::new(point(left, top), size(bar_width, bottom - top));
                add_bar(&mut path, bar);
                is_empty = false;
            }
            if !is_empty {
                paint(path, series_here.color, window);
            }
        }
    }
}

/// A row for each of `series`, in which a sample is the more opaque the higher it is.
pub(crate) fn paint_rows(series: &[(&Series, Geometry)], window: &mut Window) {
    /// All strips of the same strength are one path, so there are only as many as this in a row.
    const STRENGTHS: usize = 12;
    /// Of zero, so that it does not look like a gap.
    const FAINTEST: f32 = 0.08;

    let Some((_, geometry)) = series.first() else {
        return;
    };
    let height = geometry.plot.size.height / series.len() as f32;
    let row_gap = if series.len() == 1 {
        px(0.)
    } else {
        (height * 0.16).min(px(4.))
    };
    for (row, (series, geometry)) in series.iter().enumerate() {
        let step = geometry.step();
        let gap = if step < px(3.) { px(0.) } else { px(1.) };
        let top = geometry.plot.top() + height * row as f32;
        let mut strips: [Option<PathBuilder>; STRENGTHS] = std::array::from_fn(|_| None);
        let newest = series.samples.len().saturating_sub(1);
        for (index, sample) in series.samples.iter().enumerate() {
            let Some(value) = sample else { continue };
            let left = geometry.x(newest - index) - (step - gap) / 2.;
            let right = left + step - gap;
            if right < geometry.plot.left() || left > geometry.plot.right() {
                continue;
            }
            let strength = (value / 100.).clamp(0., 1.) * (STRENGTHS - 1) as f32;
            let path = strips[strength.round() as usize].get_or_insert_with(non_zero_fill);
            let bottom = top + height - row_gap;
            path.add_polygon(
                &[
                    point(left, top),
                    point(right, top),
                    point(right, bottom),
                    point(left, bottom),
                ],
                true,
            );
        }
        for (strength, path) in strips.into_iter().enumerate() {
            if let Some(path) = path {
                let share = strength as f32 / (STRENGTHS - 1) as f32;
                let opacity = FAINTEST + (1. - FAINTEST) * share;
                paint(path, alpha(series.color, opacity), window);
            }
        }
    }
}

/// Paints all of a series' dots as one path.
///
/// Merging the dots of every series into a single path measured no faster than one path each.
pub(crate) fn paint_dots(
    series: &Series,
    runs: &[Vec<Point<Pixels>>],
    plot: Bounds<Pixels>,
    window: &mut Window,
) {
    let mut dots = non_zero_fill();
    let min_x = plot.left() - series.dot_radius;
    let max_x = plot.right() + series.dot_radius;
    for &center in runs.iter().flatten() {
        if center.x < min_x || center.x > max_x {
            continue;
        }
        if series.dot_radius < px(2.) {
            add_octagon(&mut dots, center, series.dot_radius);
        } else if series.dot_radius <= px(3.5) {
            add_dodecagon(&mut dots, center, series.dot_radius);
        } else {
            add_circle(&mut dots, center, series.dot_radius);
        }
    }
    paint(dots, series.line_color(), window);
}

/// Marks the spot that the readout is about: a line through the samples, or a band over the slot.
pub(crate) fn paint_spot(geometry: &Geometry, age: usize, color: Hsla, window: &mut Window) {
    let plot = geometry.plot;
    let (width, opacity) = if geometry.fills_slots {
        (geometry.step().max(px(2.)), 0.14)
    } else {
        (px(1.), 0.5)
    };
    let left = geometry.x(age) - width / 2.;
    let spot = Bounds::new(point(left, plot.top()), size(width, plot.size.height));
    window.paint_quad(fill(spot, alpha(color, opacity)));
}

/// The sample that the readout is about, larger than any other dot.
pub(crate) fn paint_spot_dot(
    series: &Series,
    geometry: &Geometry,
    age: usize,
    window: &mut Window,
) {
    let Some(value) = series.sample(age) else {
        return;
    };
    let center = point(geometry.x(age), geometry.y(value));
    let radius = series.dot_radius.max(px(2.5)) + px(1.5);
    for (radius, color) in [
        (radius * 1.9, alpha(series.color, 0.28)),
        (radius, series.color),
    ] {
        let mut dot = non_zero_fill();
        add_circle(&mut dot, center, radius);
        paint(dot, color, window);
    }
}

fn paint(path: PathBuilder, color: Hsla, window: &mut Window) {
    if let Ok(path) = path.build() {
        window.paint_path(path, color);
    }
}

/// With round corners at the top, if it is large enough for them. Uses a 2-segment bevel per
/// corner (at most 0.23 px from a circular arc at `radius <= 3 px`) to avoid Bezier subdivision.
fn add_bar(path: &mut PathBuilder, bar: Bounds<Pixels>) {
    let radius = (bar.size.width / 2.).min(bar.size.height).min(px(3.));
    if radius > px(0.75) {
        let diag = radius * (1. - FRAC_1_SQRT_2);
        path.add_polygon(
            &[
                bar.bottom_left(),
                point(bar.left(), bar.top() + radius),
                point(bar.left() + diag, bar.top() + diag),
                point(bar.left() + radius, bar.top()),
                point(bar.right() - radius, bar.top()),
                point(bar.right() - diag, bar.top() + diag),
                point(bar.right(), bar.top() + radius),
                bar.bottom_right(),
            ],
            true,
        );
    } else {
        path.add_polygon(
            &[
                bar.bottom_left(),
                bar.origin,
                bar.top_right(),
                bar.bottom_right(),
            ],
            true,
        );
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

/// Looks the same as a circle up to ~3.5 px radius (max chord error 0.10 px) with straight lines.
fn add_dodecagon(path: &mut PathBuilder, center: Point<Pixels>, radius: Pixels) {
    const SIN_30: f32 = 0.5;
    const COS_30: f32 = 0.866_025_4;
    let s = radius * SIN_30;
    let c = radius * COS_30;
    let corners = [
        (px(0.), -radius),
        (s, -c),
        (c, -s),
        (radius, px(0.)),
        (c, s),
        (s, c),
        (px(0.), radius),
        (-s, c),
        (-c, s),
        (-radius, px(0.)),
        (-c, -s),
        (-s, -c),
    ];
    path.add_polygon(
        &corners.map(|(x, y)| point(center.x + x, center.y + y)),
        true,
    );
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

#[cfg(test)]
mod tests {
    use super::*;

    fn geometry(pending: f32, fills_slots: bool) -> Geometry {
        Geometry {
            plot: Bounds::new(point(px(10.), px(0.)), size(px(100.), px(50.))),
            steps: 10.,
            pending,
            fills_slots,
        }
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
            geometry(0., false).runs(&samples),
            [
                vec![point(px(50.), px(50.)), point(px(60.), px(0.))],
                vec![point(px(80.), px(25.))],
                vec![point(px(100.), px(25.)), point(px(110.), px(0.))],
            ]
        );
    }

    #[test]
    fn pending_samples_wait_beyond_the_right_edge() {
        let positions = geometry(1., false).runs(&[Some(0.), Some(100.)]);
        assert_eq!(
            positions,
            [vec![point(px(110.), px(50.)), point(px(120.), px(0.))]]
        );
    }

    #[test]
    fn a_slot_ends_where_the_next_one_starts() {
        let geometry = geometry(0., true);
        assert_eq!(geometry.x(0), px(105.));
        let run = &geometry.runs(&[Some(0.), Some(100.)])[0];
        assert_eq!(
            levels(run, geometry.step()),
            [
                point(px(90.), px(50.)),
                point(px(100.), px(50.)),
                point(px(100.), px(0.)),
                point(px(110.), px(0.)),
            ]
        );
    }

    #[test]
    fn the_pointer_finds_the_nearest_sample() {
        for fills_slots in [false, true] {
            for pending in [0., 0.4, 2.] {
                let geometry = geometry(pending, fills_slots);
                for age in 2..9 {
                    assert_eq!(geometry.age_at(geometry.x(age) + px(4.)), age);
                    assert_eq!(geometry.age_at(geometry.x(age) - px(4.)), age);
                }
                assert!(geometry.age_at(px(-500.)) <= 10 && geometry.age_at(px(500.)) == 0);
            }
        }
    }
}
