//! What goes through the network: how fast now, and how much over the past hours, days and months.
//!
//! Each platform measures this in its own way, and a snapshot must not show which. Where a value
//! has to be worked out from what a platform reports, that is done by a small struct called an
//! "adapter": its fields are what was reported, and its method is named after what the snapshot
//! needs. The formula then has a name, a place and a test, instead of being lost in a collector.
//! The one for every platform is here, and the others are next to the collector that needs them.

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use jiff::{ToSpan, ZonedDateTime, civil::DateTime, tz::TimeZone};
use serde::{Deserialize, Serialize};

use crate::{Lines, Metric, NetworkRates, NetworkTotal, Step, Timestamp};

/// What the chart of the network can show. Settings save it, so rename one only with
/// `#[serde(alias = "...")]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum NetworkMetric {
    Received,
    Sent,
}

impl Metric for NetworkMetric {
    const ALL: &'static [Self] = &[Self::Received, Self::Sent];
}

impl NetworkMetric {
    pub fn of(self, rates: NetworkRates) -> u64 {
        match self {
            Self::Received => rates.received,
            Self::Sent => rates.sent,
        }
    }
}

/// The recent speeds of a network adapter, in percent like every [`Metric`]. There is no speed that
/// would be all of it, so they are relative to `top`.
#[derive(Debug, Clone, PartialEq)]
pub struct TrafficChart {
    pub lines: Lines<NetworkMetric>,
    /// What 100% is, in bytes per second.
    pub top: u64,
}

impl Default for TrafficChart {
    fn default() -> Self {
        Self {
            lines: Lines::default(),
            top: Self::MIN_TOP,
        }
    }
}

impl TrafficChart {
    /// So that the few bytes of an idle adapter do not look like a lot.
    const MIN_TOP: u64 = 16 << 10;

    /// From speeds in bytes per second.
    pub(crate) fn of_rates(rates: Vec<(NetworkMetric, Arc<[Option<f32>]>)>) -> Self {
        let known = rates
            .iter()
            .flat_map(|(_, samples)| samples.iter().flatten());
        let peak = known.fold(0_f32, |peak, rate| peak.max(*rate)) as u64;
        let top = Self::top_for(std::iter::once(NetworkRates {
            received: peak,
            sent: peak,
        }));
        let percent = |rate: &Option<f32>| rate.map(|rate| rate / top as f32 * 100.);
        let lines = rates.into_iter();
        let lines = lines.map(|(metric, samples)| (metric, samples.iter().map(percent).collect()));
        Self {
            lines: lines.collect(),
            top,
        }
    }

    /// The lowest power of two that nothing goes above. It seldom changes, and its quarters are
    /// round numbers too.
    pub(crate) fn top_for(rates: impl Iterator<Item = NetworkRates>) -> u64 {
        let peak = rates.map(|rates| rates.received.max(rates.sent)).max();
        let top = peak.unwrap_or_default().checked_next_power_of_two();
        top.unwrap_or(u64::MAX).max(Self::MIN_TOP)
    }
}

/// Speeds, from how much had gone through at two moments.
#[derive(Debug, Clone, Copy)]
pub struct TrafficRateAdapter {
    pub before: NetworkTotal,
    pub now: NetworkTotal,
    pub elapsed: Duration,
}

impl TrafficRateAdapter {
    /// Zero if the count started again, as some drivers do after the machine was asleep.
    pub fn rates(self) -> NetworkRates {
        let per_second = |before: u64, now: u64| {
            (now.saturating_sub(before) as f64 / self.elapsed.as_secs_f64()) as u64
        };
        NetworkRates {
            received: per_second(self.before.received, self.now.received),
            sent: per_second(self.before.sent, self.now.sent),
        }
    }
}

/// Follows the total of one network adapter, to know its speeds.
#[derive(Debug, Default)]
pub struct TrafficMeter {
    previous: Option<(Instant, NetworkTotal)>,
    rates: Option<NetworkRates>,
}

impl TrafficMeter {
    pub fn sample(
        &mut self,
        step: Step,
        now: Instant,
        total: Option<NetworkTotal>,
    ) -> Option<NetworkRates> {
        if step == Step::TooSoon {
            return self.rates;
        }
        let current = total.map(|total| (now, total));
        let previous = std::mem::replace(&mut self.previous, current);
        self.rates =
            previous
                .zip(total)
                .filter(|_| step == Step::Delta)
                .map(|((moment, before), total)| {
                    TrafficRateAdapter {
                        before,
                        now: total,
                        elapsed: now.duration_since(moment),
                    }
                    .rates()
                });
        self.rates
    }
}

/// How much went through each network adapter in the past, also while this app was not running.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TrafficHistorySnapshot {
    /// The program that keeps count. `None` where the system does so by itself, as Windows does.
    pub keeper: Option<TrafficKeeper>,
    /// Those that there is a count of.
    pub adapters: Vec<AdapterTraffic>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrafficKeeper {
    /// Such as "vnStat".
    pub name: String,
    pub status: KeeperStatus,
    /// When it last saved anything.
    pub updated: Option<Timestamp>,
    /// The commands that make it work on this machine, in order. Empty if it does, or if they are not
    /// known. Not recorded, so there are none for the past.
    pub setup: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeeperStatus {
    NotInstalled,
    /// It is installed, but what goes through the network now is not counted.
    Stopped,
    Running,
}

impl KeeperStatus {
    pub const ALL: [Self; 3] = [Self::NotInstalled, Self::Stopped, Self::Running];

    /// How recordings store it, so never change one.
    pub fn code(self) -> &'static str {
        match self {
            Self::NotInstalled => "not-installed",
            Self::Stopped => "stopped",
            Self::Running => "running",
        }
    }

    pub fn from_code(code: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|status| status.code() == code)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AdapterTraffic {
    /// The same as [`NetworkAdapterInfo::name`](crate::NetworkAdapterInfo::name).
    pub name: String,
    /// When the count started.
    pub since: Option<Timestamp>,
    /// Oldest first, like the others. The last one is not over yet.
    pub hours: Vec<TrafficPeriod>,
    pub days: Vec<TrafficPeriod>,
    pub months: Vec<TrafficPeriod>,
}

impl AdapterTraffic {
    pub fn periods(&self, span: TrafficSpan) -> &[TrafficPeriod] {
        match span {
            TrafficSpan::Hours => &self.hours,
            TrafficSpan::Days => &self.days,
            TrafficSpan::Months => &self.months,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TrafficPeriod {
    pub start: Timestamp,
    /// `None` if nothing counted it, which is not the same as nothing going through.
    pub traffic: Option<NetworkTotal>,
}

/// How the past is divided. Settings save it, so rename one only with `#[serde(alias = "...")]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TrafficSpan {
    Hours,
    Days,
    Months,
}

impl TrafficSpan {
    pub const ALL: [Self; 3] = [Self::Hours, Self::Days, Self::Months];

    /// How many of them a snapshot has.
    pub const fn count(self) -> usize {
        match self {
            Self::Hours => 24,
            Self::Days => 30,
            Self::Months => 12,
        }
    }

    /// When each of the latest `count` periods starts by the calendar, oldest first. `now` is in the
    /// last one.
    pub fn starts(self, now: DateTime, count: usize) -> Vec<DateTime> {
        let midnight = now.date().at(0, 0, 0, 0);
        let last = match self {
            Self::Hours => now.date().at(now.hour(), 0, 0, 0),
            Self::Days => midnight,
            Self::Months => midnight.first_of_month(),
        };
        let start = |ago: usize| {
            let ago = ago as i64;
            last.saturating_sub(match self {
                Self::Hours => ago.hours(),
                Self::Days => ago.days(),
                Self::Months => ago.months(),
            })
        };
        (0..count).rev().map(start).collect()
    }

    /// The latest periods, each with the `traffic` since its start.
    pub fn periods(
        self,
        now: &ZonedDateTime,
        mut traffic: impl FnMut(DateTime) -> Option<NetworkTotal>,
    ) -> Vec<TrafficPeriod> {
        let starts = self.starts(now.datetime(), self.count()).into_iter();
        let period = |start| {
            Some(TrafficPeriod {
                start: moment(start, now.time_zone())?,
                traffic: traffic(start),
            })
        };
        starts.filter_map(period).collect()
    }
}

/// When a clock on the wall shows `time`. `None` only for years that no one will see.
pub(crate) fn moment(time: DateTime, zone: &TimeZone) -> Option<Timestamp> {
    let moment = time.to_zoned_datetime(zone.clone()).ok()?;
    let millis = moment.timestamp().as_millisecond();
    Some(Timestamp(millis.try_into().ok()?))
}

impl Timestamp {
    /// When a clock on the wall of this machine shows `time`.
    pub fn of_local(time: DateTime) -> Option<Self> {
        moment(time, &TimeZone::system())
    }
}

#[cfg(test)]
mod tests {
    use jiff::civil::date;

    use super::*;

    const SECOND: Duration = Duration::from_secs(1);

    fn total(received: u64, sent: u64) -> NetworkTotal {
        NetworkTotal { received, sent }
    }

    #[test]
    fn a_meter_needs_two_samples_without_a_pause() {
        let start = Instant::now();
        let mut meter = TrafficMeter::default();
        let mut rates = |step, seconds: u32, received| {
            let total = Some(total(received, 0));
            let rates = meter.sample(step, start + SECOND * seconds, total);
            rates.map(|rates| rates.received)
        };
        assert_eq!(rates(Step::Baseline, 0, 100), None);
        assert_eq!(rates(Step::Delta, 2, 300), Some(100));
        assert_eq!(rates(Step::TooSoon, 2, 999), Some(100));
        assert_eq!(rates(Step::Delta, 3, 0), Some(0), "the count started again");
        assert_eq!(rates(Step::Baseline, 60, 500), None);
    }

    #[test]
    fn the_top_of_a_chart_is_a_round_number() {
        let top = |received, sent| {
            let rates = NetworkRates { received, sent };
            TrafficChart::top_for([rates].into_iter())
        };
        assert_eq!(top(0, 3), 16 << 10);
        assert_eq!(top(1 << 20, 0), 1 << 20);
        assert_eq!(top(5, (1 << 20) + 1), 2 << 20);
        assert_eq!(top(u64::MAX, 0), u64::MAX);
        assert_eq!(TrafficChart::top_for([].into_iter()), 16 << 10);
    }

    #[test]
    fn periods_follow_the_calendar() {
        let now = date(2027, 1, 31).at(1, 45, 10, 0);
        let hours = TrafficSpan::Hours.starts(now, 3);
        let day = date(2027, 1, 31);
        let expected = [
            date(2027, 1, 30).at(23, 0, 0, 0),
            day.at(0, 0, 0, 0),
            day.at(1, 0, 0, 0),
        ];
        assert_eq!(hours, expected);
        let days = TrafficSpan::Days.starts(now, 2);
        assert_eq!(days, [date(2027, 1, 30), day].map(|day| day.at(0, 0, 0, 0)));
        // The month before one of 31 days does not get skipped.
        let months = TrafficSpan::Months.starts(date(2027, 3, 31).at(0, 0, 0, 0), 4);
        let expected = [(2026, 12), (2027, 1), (2027, 2), (2027, 3)];
        assert_eq!(months, expected.map(|(y, m)| date(y, m, 1).at(0, 0, 0, 0)));
    }

    #[test]
    fn a_period_that_was_not_counted_is_not_zero() {
        let now = date(2027, 1, 31).at(1, 45, 10, 0);
        let now = now.to_zoned_datetime(TimeZone::UTC).unwrap();
        let yesterday = date(2027, 1, 30).at(0, 0, 0, 0);
        let days =
            TrafficSpan::Days.periods(&now, |start| (start == yesterday).then_some(total(1, 2)));
        assert_eq!(days.len(), 30);
        assert_eq!(days[28].traffic, Some(total(1, 2)));
        assert_eq!(days[29].traffic, None);
        assert_eq!(days[29].start.since(days[28].start), SECOND * 24 * 60 * 60);
    }
}
