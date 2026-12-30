//! Lines of any units in one chart: which axis each has, and how far up it goes.

use std::sync::Arc;

use gpui::{Hsla, SharedString};
use monitor_design::{Series, Track};

use super::{
    amount,
    chart::{Axes, Measured, ValueAxis},
};

/// What a line is measured in. Lines with the same one share an axis.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unit {
    Percent,
    Celsius,
    /// Anything else, with the unit that its name ends with.
    Amount {
        unit: Option<SharedString>,
        /// Whether it is so much each second.
        rate: bool,
    },
}

impl Unit {
    pub fn watts() -> Self {
        Self::Amount {
            unit: Some("W".into()),
            rate: false,
        }
    }
}

/// A line to be drawn with others.
pub struct Line {
    /// As it was measured, in its unit.
    pub measured: Measured,
    pub name: SharedString,
    pub color: Hsla,
    pub unit: Unit,
    /// Lines of the same metric are always on one scale, to be compared. Others may have nothing in
    /// common but their unit.
    pub metric: SharedString,
}

pub fn peak(samples: &[Option<f32>]) -> f64 {
    let known = samples.iter().flatten().filter(|sample| sample.is_finite());
    known.fold(0., |peak, sample| peak.max(f64::from(*sample)))
}

/// From 0 to 100, which is `top`.
pub fn relative_to(top: f64, samples: &[Option<f32>]) -> Arc<[Option<f32>]> {
    let relative = |sample: &f32| (f64::from(*sample) / top * 100.).clamp(0., 100.) as f32;
    let samples = samples.iter();
    samples.map(|it| it.as_ref().map(relative)).collect()
}

/// How far up each line of one unit goes, and what their axis says.
///
/// `is_mixed` says that they are of several metrics. If one would then be too flat to see, each is
/// relative to its own peak.
pub fn tops(
    peaks: &[f64],
    is_mixed: bool,
    unit: Option<SharedString>,
    rate: bool,
) -> (Vec<f64>, ValueAxis) {
    let known = || peaks.iter().copied().filter(|peak| *peak > 0.);
    let highest = known().fold(0., f64::max);
    let lowest = known().fold(f64::INFINITY, f64::min);
    if is_mixed && highest > lowest * 10. {
        let own = peaks
            .iter()
            .map(|it| amount::nice_top(*it, unit.as_deref()));
        return (own.collect(), ValueAxis::PERCENT);
    }
    let top = amount::nice_top(highest, unit.as_deref());
    (
        vec![top; peaks.len()],
        ValueAxis::Amount { top, unit, rate },
    )
}

/// What `overlaid_chart` needs to show `lines`. The first unit has the axis at the left, and a
/// second one that at the right. More have no axis in common: each line then goes up to its own top.
pub fn plot(lines: Vec<Line>) -> (Vec<Track>, Axes) {
    let slowest = lines.iter().max_by_key(|line| line.measured.seconds);
    let (seconds, clock) = slowest.map_or((1, Default::default()), |line| {
        (line.measured.seconds, line.measured.clock)
    });
    let mut units: Vec<Unit> = Vec::new();
    for line in &lines {
        if !units.contains(&line.unit) {
            units.push(line.unit.clone());
        }
    }
    let mut all_tops = vec![100.; lines.len()];
    let mut axes = Vec::new();
    for unit in &units {
        let of_unit = || lines.iter().enumerate().filter(|(_, it)| it.unit == *unit);
        axes.push(match unit {
            Unit::Percent => ValueAxis::PERCENT,
            Unit::Celsius => ValueAxis::CELSIUS,
            Unit::Amount { unit, rate } => {
                let peaks: Vec<_> = of_unit()
                    .map(|(_, line)| peak(&line.measured.samples))
                    .collect();
                let mut metrics = of_unit().map(|(_, line)| &line.metric);
                let first = metrics.next();
                let is_mixed = metrics.any(|metric| Some(metric) != first);
                let (tops, axis) = tops(&peaks, is_mixed, unit.clone(), *rate);
                for ((index, _), top) in of_unit().zip(tops) {
                    all_tops[index] = top;
                }
                axis
            }
        });
    }
    let has_axes = units.len() <= 2;
    let first_unit = units.first().cloned();
    let is_first = |unit: &Unit| Some(unit) == first_unit.as_ref();
    let is_alone = has_axes && lines.iter().filter(|line| is_first(&line.unit)).count() == 1;

    let mut tracks: Vec<(SharedString, u64, Vec<Series>)> = Vec::new();
    for (line, top) in lines.into_iter().zip(all_tops) {
        let (samples, axis) = match line.unit.clone() {
            Unit::Percent => (None, ValueAxis::PERCENT),
            Unit::Celsius => (None, ValueAxis::CELSIUS),
            Unit::Amount { unit, rate } => (Some(top), ValueAxis::Amount { top, unit, rate }),
        };
        let measured = line.measured.every(seconds);
        let samples = match samples {
            Some(top) => relative_to(top, &measured.samples),
            None => measured.samples,
        };
        let is_beside = has_axes && !is_first(&line.unit);
        let series = if is_alone && !is_beside {
            Series::area(samples, line.color)
        } else {
            Series::line(samples, line.color)
        };
        let series = series.named(line.name, move |value| axis.reading(value));
        let series = if is_beside { series.beside() } else { series };
        let track = measured.track;
        match tracks.iter_mut().find(|(name, ..)| *name == track) {
            Some((.., lines)) => lines.push(series),
            None => tracks.push((track, measured.end, vec![series])),
        }
    }
    let mut own = axes.into_iter();
    let axes = Axes {
        values: match has_axes {
            true => own.next().unwrap_or(ValueAxis::PERCENT),
            false => ValueAxis::PERCENT,
        },
        right: own.next().filter(|_| has_axes),
        seconds,
        clock,
    };
    let tracks = tracks.into_iter();
    let tracks = tracks.map(|(name, end, series)| Track::new(name, series, end));
    (tracks.collect(), axes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(peak: f32, seconds: usize, unit: Unit, metric: &'static str) -> Line {
        Line {
            measured: Measured {
                track: metric.into(),
                samples: [Some(peak / 2.), None, Some(peak)].into(),
                end: 3,
                seconds,
                clock: Default::default(),
            },
            name: metric.into(),
            color: Hsla::default(),
            unit,
            metric: metric.into(),
        }
    }

    fn ms() -> Unit {
        Unit::Amount {
            unit: Some("ms".into()),
            rate: false,
        }
    }

    #[test]
    fn lines_share_a_scale_unless_one_would_be_flat() {
        let axis = |lines| plot(lines).1.values;
        let far_apart = |other| vec![line(3., 5, ms(), "a"), line(900., 5, ms(), other)];
        assert!(matches!(
            axis(far_apart("a")),
            ValueAxis::Amount { top: 1000., .. }
        ));
        assert!(matches!(axis(far_apart("b")), ValueAxis::Unit("%")));
        assert!(matches!(
            axis(vec![line(3., 5, ms(), "a"), line(9., 5, ms(), "b")]),
            ValueAxis::Amount { top: 10., .. }
        ));
        let (_, axes) = plot(vec![line(1., 5, ms(), "a"), line(1., 30, ms(), "b")]);
        assert_eq!(axes.seconds, 30, "that of the slowest one");
    }

    #[test]
    fn a_second_unit_has_an_axis_and_a_third_leaves_none() {
        let usage = || line(40., 1, Unit::Percent, "cpu");
        let heat = || line(60., 5, Unit::Celsius, "heat");
        let (tracks, axes) = plot(vec![usage(), heat()]);
        assert_eq!((tracks.len(), axes.seconds), (2, 5));
        assert_eq!(axes.values.label(50), "50%");
        assert_eq!(axes.right.unwrap().label(50), "50 °C");
        assert!(plot(vec![usage(), usage()]).1.right.is_none());

        let (_, axes) = plot(vec![heat(), usage(), line(900., 5, ms(), "wait")]);
        assert_eq!(axes.values.label(50), "50%", "of the top of each");
        assert!(axes.right.is_none());
        assert!(plot(Vec::new()).0.is_empty());
    }
}
