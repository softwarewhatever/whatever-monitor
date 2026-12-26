//! Turns what Windows says into what the snapshots say. See
//! [`TrafficRateAdapter`](monitor_core::TrafficRateAdapter) for why each is a struct.

use std::ops::Add;

use jiff::civil::DateTime;
use monitor_core::{AdapterKind, NetworkTotal, Timestamp};

/// What a network interface is.
pub(crate) struct AdapterKindAdapter {
    /// A number of the IANA, which "ipifcons.h" calls `IF_TYPE_...`.
    pub if_type: u32,
    pub is_hardware: bool,
}

impl AdapterKindAdapter {
    /// `None` for the one that the machine talks to itself through.
    pub fn kind(&self) -> Option<AdapterKind> {
        Some(match self.if_type {
            24 => return None,
            71 => AdapterKind::Wireless,
            // WiMAX, GSM and CDMA.
            237 | 243 | 244 => AdapterKind::Mobile,
            // PPP, "proprietary virtual" as WireGuard and others call themselves, and tunnels.
            23 | 53 | 131 => AdapterKind::Tunnel,
            _ if self.is_hardware => AdapterKind::Wired,
            _ => AdapterKind::Virtual,
        })
    }
}

/// The speed agreed on with the other end, which Windows gives for each direction.
pub(crate) struct LinkSpeedAdapter {
    /// In bits per second, like the next one.
    pub receive: u64,
    pub transmit: u64,
}

impl LinkSpeedAdapter {
    /// The slower one. `None` if it is not known.
    pub fn mbps(&self) -> Option<u32> {
        // An interface that does not know gives the largest number, or none.
        let is_known = |speed: &u64| *speed != u64::MAX;
        let speeds = [self.receive, self.transmit].into_iter().filter(is_known);
        let mbps = u32::try_from(speeds.min()? / 1_000_000).ok()?;
        (mbps > 0).then_some(mbps)
    }
}

/// How much went through in a month. Windows only knows about each of the last 60 days, so this
/// adds them up.
pub(crate) struct MonthTrafficAdapter<'a> {
    /// When each starts, oldest first.
    pub days: &'a [(DateTime, Option<NetworkTotal>)],
    /// When the month starts.
    pub month: DateTime,
}

impl MonthTrafficAdapter<'_> {
    /// `None` also if its first days are too long ago: the rest of them would pass for all of it.
    pub fn total(&self) -> Option<NetworkTotal> {
        let (first, _) = self.days.first()?;
        if *first > self.month {
            return None;
        }
        let its_days = self
            .days
            .iter()
            .filter(|(start, _)| start.first_of_month() == self.month);
        its_days
            .filter_map(|(_, traffic)| *traffic)
            .reduce(NetworkTotal::add)
    }
}

/// A moment as Windows counts: in tenths of a microsecond since 1601.
pub(crate) struct UniversalTimeAdapter {
    pub time: Timestamp,
}

impl UniversalTimeAdapter {
    pub fn ticks(&self) -> i64 {
        /// Between the start of 1601 and that of 1970.
        const MILLIS_BEFORE_UNIX: i64 = 11_644_473_600_000;
        const TICKS_PER_MILLI: i64 = 10_000;
        (self.time.0 as i64 + MILLIS_BEFORE_UNIX) * TICKS_PER_MILLI
    }
}

#[cfg(test)]
mod tests {
    use jiff::civil::date;
    use monitor_core::TrafficSpan;

    use super::*;

    #[test]
    fn tells_interfaces_apart() {
        let kind = |if_type, is_hardware| {
            AdapterKindAdapter {
                if_type,
                is_hardware,
            }
            .kind()
        };
        assert_eq!(kind(6, true), Some(AdapterKind::Wired));
        // Such as those of Hyper-V.
        assert_eq!(kind(6, false), Some(AdapterKind::Virtual));
        assert_eq!(kind(71, true), Some(AdapterKind::Wireless));
        assert_eq!(kind(243, true), Some(AdapterKind::Mobile));
        assert_eq!(kind(53, false), Some(AdapterKind::Tunnel));
        assert_eq!(kind(24, false), None);
    }

    #[test]
    fn an_unknown_speed_is_not_a_fast_one() {
        let mbps = |receive, transmit| LinkSpeedAdapter { receive, transmit }.mbps();
        assert_eq!(mbps(1_000_000_000, 1_000_000_000), Some(1000));
        assert_eq!(mbps(866_700_000, 780_000_000), Some(780));
        assert_eq!(mbps(u64::MAX, 100_000_000), Some(100));
        assert_eq!(mbps(u64::MAX, u64::MAX), None);
        assert_eq!(mbps(0, 0), None);
    }

    #[test]
    fn a_month_is_the_sum_of_its_days_if_all_are_known_about() {
        let now = date(2026, 12, 26).at(17, 0, 0, 0);
        // The first one is 28 October.
        let days = TrafficSpan::Days.starts(now, 60).into_iter();
        let used = Some(NetworkTotal {
            received: 2,
            sent: 1,
        });
        let days: Vec<_> = days
            .map(|start| (start, used.filter(|_| start.day() != 5)))
            .collect();
        let received = |month| {
            let month = date(2026, month, 1).at(0, 0, 0, 0);
            let total = MonthTrafficAdapter { days: &days, month }.total();
            total.map(|total| total.received)
        };
        assert_eq!(received(12), Some(25 * 2), "without the 5th");
        assert_eq!(received(11), Some(29 * 2));
        assert_eq!(received(10), None, "most of it is too long ago");
        assert_eq!(received(9), None);
        let nothing = [(date(2026, 12, 1).at(0, 0, 0, 0), None)];
        let month = nothing[0].0;
        let days = &nothing;
        assert_eq!(MonthTrafficAdapter { days, month }.total(), None);
    }

    #[test]
    fn counts_time_from_1601() {
        let ticks = |millis| {
            UniversalTimeAdapter {
                time: Timestamp(millis),
            }
            .ticks()
        };
        assert_eq!(ticks(0), 116_444_736_000_000_000);
        assert_eq!(ticks(1), 116_444_736_000_010_000);
    }
}
