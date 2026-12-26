use std::{
    collections::{BTreeMap, HashMap},
    time::Duration,
};

use jiff::{ZonedDateTime, civil::DateTime};
use monitor_core::{
    AdapterTraffic, Collector, Failure, FailureCause, FailureLog, LoadFailure, NetworkTotal,
    Timestamp, TrafficHistorySnapshot, TrafficSpan,
};
use windows::{
    Foundation::DateTime as UniversalTime,
    Networking::Connectivity::{
        ConnectionProfile, DataUsageGranularity, NetworkInformation, NetworkUsageStates, TriStates,
    },
    Win32::Foundation::E_ACCESSDENIED,
    core::Error,
};

use crate::{
    interfaces,
    readings::{MonthTrafficAdapter, UniversalTimeAdapter},
};

/// It knows nothing older.
const DAYS: usize = 60;

/// How much went through the network in the past. Windows keeps count of it by itself, for each
/// network that the machine was ever connected to.
pub struct TrafficHistoryCollector {
    /// The periods that are over, which do not change anymore.
    known: HashMap<Period, NetworkTotal>,
    failures: FailureLog,
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct Period {
    adapter: u128,
    /// The name of the network.
    network: String,
    start: Timestamp,
    end: Timestamp,
}

/// When each period starts by the calendar.
type Totals = Vec<(DateTime, Option<NetworkTotal>)>;

impl TrafficHistoryCollector {
    pub fn new() -> Self {
        Self {
            known: HashMap::new(),
            failures: FailureLog::default(),
        }
    }

    fn load(&mut self, now: &ZonedDateTime) -> Result<Vec<AdapterTraffic>, FailureCause> {
        let interfaces = interfaces::interfaces()?;
        let mut networks: BTreeMap<u128, Vec<ConnectionProfile>> = BTreeMap::new();
        for profile in NetworkInformation::GetConnectionProfiles().map_err(cause)? {
            // One that was not used for long may no longer belong to an adapter.
            let adapter = profile.NetworkAdapter();
            if let Ok(id) = adapter.and_then(|adapter| adapter.NetworkAdapterId()) {
                networks.entry(id.to_u128()).or_default().push(profile);
            }
        }

        let mut adapters = Vec::new();
        for (guid, profiles) in networks {
            let Some(interface) = interfaces.iter().find(|it| it.guid == guid) else {
                continue;
            };
            let hours = TrafficSpan::Hours;
            let hours = self.totals(guid, &profiles, hours, hours.count(), now)?;
            let days = self.totals(guid, &profiles, TrafficSpan::Days, DAYS, now)?;
            let find = |totals: &Totals, start| totals.iter().find(|(it, _)| *it == start)?.1;
            adapters.push(AdapterTraffic {
                name: interface.name.clone(),
                // Windows does not say.
                since: None,
                hours: TrafficSpan::Hours.periods(now, |start| find(&hours, start)),
                days: TrafficSpan::Days.periods(now, |start| find(&days, start)),
                months: TrafficSpan::Months.periods(now, |month| {
                    MonthTrafficAdapter { days: &days, month }.total()
                }),
            });
        }
        let oldest = now.timestamp().as_millisecond() as u64 - DAYS as u64 * 24 * 60 * 60 * 1000;
        self.known.retain(|period, _| period.end.0 >= oldest);
        Ok(adapters)
    }

    /// What went through an adapter in each of the latest `count` periods, over all its networks.
    fn totals(
        &mut self,
        adapter: u128,
        networks: &[ConnectionProfile],
        span: TrafficSpan,
        count: usize,
        now: &ZonedDateTime,
    ) -> Result<Totals, FailureCause> {
        let granularity = match span {
            TrafficSpan::Hours => DataUsageGranularity::PerHour,
            TrafficSpan::Days | TrafficSpan::Months => DataUsageGranularity::PerDay,
        };
        let present = Timestamp(now.timestamp().as_millisecond() as u64);
        let starts = span.starts(now.datetime(), count);
        let mut totals = Vec::new();
        for (index, &start) in starts.iter().enumerate() {
            // The last one is not over.
            let next = starts.get(index + 1);
            let end = next.map_or(Some(present), |next| Timestamp::of_local(*next));
            // Each on its own: a list of them would lack those in which nothing went through,
            // without saying which.
            let mut total: Option<NetworkTotal> = None;
            if let Some((from, end)) = Timestamp::of_local(start).zip(end) {
                for profile in networks {
                    let period = Period {
                        adapter,
                        network: profile.ProfileName().map_err(cause)?.to_string(),
                        start: from,
                        end,
                    };
                    let used = match self.known.get(&period) {
                        Some(known) => Some(*known),
                        None => usage(profile, from, end, granularity).map_err(cause)?,
                    };
                    let Some(used) = used else { continue };
                    if next.is_some() {
                        self.known.insert(period, used);
                    }
                    total = Some(total.unwrap_or_default() + used);
                }
            }
            totals.push((start, total));
        }
        Ok(totals)
    }
}

/// `None` if Windows has counted nothing, or does not know.
fn usage(
    network: &ConnectionProfile,
    start: Timestamp,
    end: Timestamp,
    granularity: DataUsageGranularity,
) -> Result<Option<NetworkTotal>, Error> {
    let time = |time| UniversalTime {
        UniversalTime: UniversalTimeAdapter { time }.ticks(),
    };
    let any = NetworkUsageStates {
        Roaming: TriStates::DoNotCare,
        Shared: TriStates::DoNotCare,
    };
    let usages = network
        .GetNetworkUsageAsync(time(start), time(end), granularity, any)?
        .join()?;
    let mut total: Option<NetworkTotal> = None;
    for usage in usages {
        let used = NetworkTotal {
            received: usage.BytesReceived()?,
            sent: usage.BytesSent()?,
        };
        total = Some(total.unwrap_or_default() + used);
    }
    Ok(total)
}

fn cause(error: Error) -> FailureCause {
    if error.code() == E_ACCESSDENIED {
        FailureCause::Denied
    } else {
        FailureCause::Other(error.message())
    }
}

impl Default for TrafficHistoryCollector {
    fn default() -> Self {
        Self::new()
    }
}

impl LoadFailure for TrafficHistoryCollector {
    fn load_failures(&self) -> Vec<Failure> {
        self.failures.failures().to_vec()
    }
}

impl Collector for TrafficHistoryCollector {
    type Output = TrafficHistorySnapshot;

    fn interval(&self) -> Duration {
        Duration::from_secs(60)
    }

    fn collect(&mut self) -> TrafficHistorySnapshot {
        self.failures.clear();
        let adapters = self.load(&ZonedDateTime::now());
        let source = "ConnectionProfile.GetNetworkUsageAsync";
        let adapters = self.failures.load("Traffic history", source, adapters);
        TrafficHistorySnapshot {
            // Windows does it by itself.
            keeper: None,
            adapters: adapters.unwrap_or_default(),
        }
    }
}
