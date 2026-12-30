//! How it is shown whether something works, such as what a service depends on.

use gpui::{Pixels, SharedString, Size};
use monitor_core::SOURCE_HISTORY_LEN;
use monitor_design::{ChartClass, ChartStyle, Health, Status, StatusChart};

use super::{
    amount,
    chart::{Axes, Measured, ValueAxis},
};
use crate::hub::ChartClock;

/// A metric that says so with 1 or 0.
pub fn is_up(value: f32) -> bool {
    value >= 0.5
}

/// `value` is the latest one, or `None` if it is not known now. `past` may still have what was.
pub fn status(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    value: Option<f32>,
    past: Option<&Measured>,
) -> Status {
    let samples: Vec<_> = past.map_or_else(Vec::new, |past| {
        past.samples.iter().map(|it| it.map(is_up)).collect()
    });
    let health = match value.map(is_up) {
        Some(true) => Health::Up,
        Some(false) => Health::Down,
        None => Health::Unknown,
    };
    let seconds = past.map_or(1, |past| past.seconds);
    Status {
        id: id.into(),
        label: label.into(),
        place: SharedString::default(),
        health,
        detail: detail(value.map(is_up), &samples, seconds),
        samples: samples.into(),
    }
}

/// For how long it has been so, as far as its samples tell.
fn detail(is_up: Option<bool>, samples: &[Option<bool>], seconds: usize) -> SharedString {
    let Some(is_up) = is_up else {
        return "Not known".into();
    };
    let word = if is_up { "Up" } else { "Down" };
    let same = samples.iter().rev().take_while(|it| **it == Some(is_up));
    let same = same.count();
    let before = &samples[..samples.len() - same];
    // Since its first sample or a gap, it may have been so for much longer.
    let has_turned = before.last() == Some(&Some(!is_up));
    match (has_turned, same) {
        (true, 0 | 1) if is_up => "Just came back".into(),
        (true, 0 | 1) => "Just went down".into(),
        (true, count) => format!("{word} for {}", amount::age((count - 1) * seconds)).into(),
        (false, count) if !is_up && count > 1 => {
            format!("{word} for over {}", amount::age((count - 1) * seconds)).into()
        }
        (false, _) => word.into(),
    }
}

/// `size` is what it has. `seconds` are those from one sample to the next.
pub fn status_chart(
    statuses: Vec<Status>,
    size: Size<Pixels>,
    seconds: usize,
    clock: ChartClock,
    style: ChartStyle,
) -> StatusChart {
    let span = amount::age(SOURCE_HISTORY_LEN * seconds);
    let time = Axes::new(ValueAxis::PERCENT, seconds, clock).time_label();
    StatusChart::new(statuses, size, SOURCE_HISTORY_LEN, format!("over {span}"))
        .dense(ChartClass::Status.resolve(style) == ChartStyle::Dense)
        .readout(time, move |samples| amount::age(samples * seconds))
}

/// What [`status_chart`] needs to show all of them.
pub fn natural_height(count: usize, width: Pixels, style: ChartStyle) -> Pixels {
    match ChartClass::Status.resolve(style) {
        ChartStyle::Dense => StatusChart::dense_height(count),
        _ => StatusChart::natural_height(count, width),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_says_for_how_long() {
        let [up, down, gap] = [Some(true), Some(false), None];
        for (is_up, samples, expected) in [
            (up, &[up, up][..], "Up"),
            (up, &[], "Up"),
            (up, &[up, down, up, up, up], "Up for 10 s"),
            (up, &[down, up], "Just came back"),
            (down, &[up, down], "Just went down"),
            (down, &[up, down, down, down], "Down for 10 s"),
            // It was so already before anybody looked.
            (down, &[down, down, down], "Down for over 10 s"),
            (down, &[up, gap, down, down], "Down for over 5 s"),
            (down, &[down], "Down"),
            (None, &[up, down], "Not known"),
        ] {
            assert_eq!(detail(is_up, samples, 5), expected, "{samples:?}");
        }
    }

    #[test]
    fn what_is_not_known_is_not_down() {
        let past = Measured {
            track: "up".into(),
            samples: [Some(1.), Some(0.), None].into(),
            end: 3,
            seconds: 5,
            clock: ChartClock::default(),
        };
        let unknown = status("up", "Up", None, Some(&past));
        assert_eq!(unknown.health, Health::Unknown);
        assert_eq!(*unknown.samples, [Some(true), Some(false), None]);
        assert_eq!(status("up", "Up", Some(0.), None).health, Health::Down);
    }
}
