//! Values in any unit, such as those of a metric from a source, and the axes that have room for them.

use gpui::SharedString;
use monitor_core::{MetricKind, SourceMetric};

use crate::format;

/// The end of an axis that has room for `max` and round values at its quarters.
pub fn nice_top(max: f64, unit: Option<&str>) -> f64 {
    const MINUTE: f64 = 60.;
    const HOUR: f64 = 60. * MINUTE;
    const DAY: f64 = 24. * HOUR;
    const TIMES: [f64; 13] = [
        2. * MINUTE,
        4. * MINUTE,
        8. * MINUTE,
        20. * MINUTE,
        40. * MINUTE,
        HOUR,
        2. * HOUR,
        4. * HOUR,
        12. * HOUR,
        DAY,
        2. * DAY,
        4. * DAY,
        8. * DAY,
    ];
    if !max.is_finite() || max <= 0. {
        return 1.;
    }
    if unit == Some("seconds") && max > MINUTE {
        let time = TIMES.into_iter().find(|time| max <= *time);
        return time.unwrap_or_else(|| nice_top(max / DAY, None) * DAY);
    }
    if unit == Some("bytes") && max >= 1024. {
        let scale = 1024_f64.powf(max.log(1024.).floor());
        return nice_top(max / scale, None) * scale;
    }
    let base = 10_f64.powf(max.log10().floor());
    let nice = [1., 2., 4., 6., 8., 10.];
    // Whatever rounding did to it, it is at most 10.
    let step = nice.into_iter().find(|step| max / base <= *step);
    step.unwrap_or(10.) * base
}

/// How many samples there are from one labeled moment to the next, so that the labels are round.
pub fn samples_between_ages(seconds_per_sample: usize) -> usize {
    let is_round = |samples: &usize| {
        let seconds = samples * seconds_per_sample;
        // Also what adds up to whole minutes, such as 20 s.
        seconds.is_multiple_of(60) || 60_usize.is_multiple_of(seconds)
    };
    [10, 12, 15].into_iter().find(is_round).unwrap_or(10)
}

pub fn age(seconds: usize) -> SharedString {
    match (seconds / 60, seconds % 60) {
        (minutes, _) if minutes >= 60 => match (minutes / 60, minutes % 60) {
            (hours, 0) => format!("{hours} h").into(),
            (hours, minutes) => format!("{hours} h {minutes} min").into(),
        },
        (0, seconds) => format!("{seconds} s").into(),
        (minutes, 0) => format!("{minutes} min").into(),
        (minutes, seconds) => format!("{minutes} min {seconds} s").into(),
    }
}

/// The latest value as the charts have it: a counter by its rate, if it already has one.
pub fn of_metric(metric: &SourceMetric, unit: Option<&str>) -> String {
    match (metric.kind, metric.rate) {
        (MetricKind::Counter, Some(rate)) => per_second(rate, unit),
        _ => known(metric.value, unit),
    }
}

pub fn per_second(rate: f64, unit: Option<&str>) -> String {
    match unit {
        // As a duration for each second, it would be hard to read.
        Some("seconds") => format!("{} s/s", format_number(rate)),
        _ => format!("{}/s", long(rate, unit)),
    }
}

pub fn known(value: Option<f64>, unit: Option<&str>) -> String {
    value.map_or_else(|| "–".to_owned(), |value| long(value, unit))
}

pub fn long(value: f64, unit: Option<&str>) -> String {
    match unit.map(str::trim).filter(|unit| !unit.is_empty()) {
        Some("seconds") if value >= 60. => format::duration(value as u64).into(),
        Some("seconds") => format!("{} s", format_number(value)),
        Some("bytes") if value >= 1024. => format::bytes(value as u64).into(),
        Some("bytes") => format!("{} B", format_number(value)),
        Some("%") => format!("{}%", format_number(value)),
        Some("W") => format::watts(Some(value as f32)).into(),
        Some(unit) => format!("{} {unit}", format_number(value)),
        None => format_number(value),
    }
}

/// Like [`long`], but as short as it can be, for an axis.
pub fn short(value: f64, unit: Option<&str>) -> String {
    match unit {
        _ if value == 0. => "0".into(),
        Some("seconds") if value >= 60. => {
            let duration = format::duration(value as u64);
            let short = duration
                .strip_suffix(" 0 h")
                .or_else(|| duration.strip_suffix(" 0 min"));
            short.unwrap_or(&duration).to_owned()
        }
        Some("bytes") if value >= 1024. => format::round_bytes(value as u64).into(),
        Some("seconds" | "bytes" | "%") => long(value, unit),
        // Next to every line, any other unit would only take room.
        _ => {
            let number = format_number(value);
            if number.contains('.') && number.ends_with(|last: char| last.is_ascii_digit()) {
                number.trim_end_matches('0').trim_end_matches('.').into()
            } else {
                number
            }
        }
    }
}

fn format_number(value: f64) -> String {
    let abs = value.abs();
    if abs >= 1e9 {
        format!("{:.2}G", value / 1e9)
    } else if abs >= 1e6 {
        format!("{:.2}M", value / 1e6)
    } else if abs >= 1e4 {
        format!("{:.1}k", value / 1e3)
    } else if abs.fract() == 0. || abs >= 100. {
        format!("{value:.0}")
    } else if abs < 0.1 {
        format!("{value:.3}")
    } else {
        format!("{value:.2}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn axes_end_at_round_values() {
        assert_eq!(nice_top(0., None), 1.);
        assert_eq!(nice_top(3., None), 4.);
        assert_eq!(nice_top(53., None), 60.);
        assert_eq!(nice_top(96., None), 100.);
        assert_eq!(nice_top(3000., Some("bytes")), 4096.);
        let week = nice_top(594_820., Some("seconds"));
        assert_eq!(short(week, Some("seconds")), "8 d");
        assert_eq!(short(week / 4., Some("seconds")), "2 d");
        assert_eq!(short(1.5, Some("ms")), "1.5");
        assert_eq!(long(594_820., Some("seconds")), "6 d 21 h");
        assert_eq!(known(None, Some("ms")), "–");
        assert_eq!(long(28.000001, Some("W")), "28 W");
        assert_eq!(short(7.5, Some("W")), "7.5");
    }

    #[test]
    fn ages_are_round() {
        for (seconds, first) in [
            (1, "10 s"),
            (5, "1 min"),
            (10, "2 min"),
            (15, "3 min"),
            (30, "5 min"),
            (60, "10 min"),
            (360, "1 h"),
            (1440, "4 h"),
        ] {
            assert_eq!(age(samples_between_ages(seconds) * seconds), first);
        }
        assert_eq!(age(6000), "1 h 40 min");
    }
}
