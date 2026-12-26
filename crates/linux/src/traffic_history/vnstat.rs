//! Reads what vnStat has counted. Its database is its own business, but it prints it as JSON.

use std::{collections::HashMap, path::Path, process::Command};

use jiff::civil::{Date, DateTime, Time};
use monitor_core::{FailureCause, NetworkTotal, Timestamp, TrafficSpan};
use serde::Deserialize;

/// By when each period starts.
type Rows = HashMap<DateTime, NetworkTotal>;

/// What vnStat has counted for one adapter.
#[derive(Debug, Default)]
pub(super) struct Counted {
    pub name: String,
    pub since: Option<Timestamp>,
    pub updated: Option<Timestamp>,
    hours: Rows,
    days: Rows,
    months: Rows,
}

impl Counted {
    pub fn rows(&self, span: TrafficSpan) -> &Rows {
        match span {
            TrafficSpan::Hours => &self.hours,
            TrafficSpan::Days => &self.days,
            TrafficSpan::Months => &self.months,
        }
    }

    fn rows_mut(&mut self, span: TrafficSpan) -> &mut Rows {
        match span {
            TrafficSpan::Hours => &mut self.hours,
            TrafficSpan::Days => &mut self.days,
            TrafficSpan::Months => &mut self.months,
        }
    }
}

pub(super) fn read(program: &Path) -> Result<Vec<Counted>, FailureCause> {
    let mut all = Vec::new();
    // Without a mode it prints everything, which is a lot.
    for span in TrafficSpan::ALL {
        let mode = match span {
            TrafficSpan::Hours => "h",
            TrafficSpan::Days => "d",
            TrafficSpan::Months => "m",
        };
        let output = Command::new(program)
            .args(["--json", mode, &span.count().to_string()])
            .output()?;
        if !output.status.success() {
            let errors = [output.stderr, output.stdout].concat();
            let errors = String::from_utf8_lossy(&errors);
            let first = errors.lines().find(|line| !line.trim().is_empty());
            let error = first.unwrap_or("It failed without saying why");
            return Err(FailureCause::Other(error.to_owned()));
        }
        add(&mut all, span, &output.stdout)?;
    }
    Ok(all)
}

/// Adds the rows of one report to what is known about each adapter.
fn add(all: &mut Vec<Counted>, span: TrafficSpan, json: &[u8]) -> Result<(), FailureCause> {
    let malformed = |_| FailureCause::Malformed;
    let Version { version } = serde_json::from_slice(json).map_err(malformed)?;
    // The first one, of vnStat 1, has other names and units.
    if version != "2" {
        return Err(FailureCause::Unsupported);
    }
    let report: Report = serde_json::from_slice(json).map_err(malformed)?;
    for interface in report.interfaces {
        let position = all.iter().position(|it| it.name == interface.name);
        let counted = match position {
            Some(position) => &mut all[position],
            None => {
                let time = |moment: Moment| Timestamp::of_local(VnstatTimeAdapter(moment).time()?);
                all.push(Counted {
                    name: interface.name,
                    since: time(interface.created),
                    updated: time(interface.updated),
                    ..Default::default()
                });
                all.last_mut().expect("it was just added")
            }
        };
        let traffic = interface.traffic;
        let rows = match span {
            TrafficSpan::Hours => traffic.hour,
            TrafficSpan::Days => traffic.day,
            TrafficSpan::Months => traffic.month,
        };
        let rows = rows.into_iter().filter_map(|row| {
            let total = NetworkTotal {
                received: row.rx,
                sent: row.tx,
            };
            Some((VnstatTimeAdapter(row.moment).time()?, total))
        });
        counted.rows_mut(span).extend(rows);
    }
    Ok(())
}

/// A time on the calendar, from only as much of a date as vnStat gives: a month has no day, and a
/// day no hour. Newer versions also give it as a number, but only since 2.10.
struct VnstatTimeAdapter(Moment);

impl VnstatTimeAdapter {
    /// When it starts. `None` if there is no such date.
    fn time(&self) -> Option<DateTime> {
        let Moment { date, time } = &self.0;
        let (hour, minute) = time
            .as_ref()
            .map_or((0, 0), |time| (time.hour, time.minute));
        let date = Date::new(date.year, date.month, date.day.unwrap_or(1)).ok()?;
        let time = Time::new(hour, minute, 0, 0).ok()?;
        Some(date.to_datetime(time))
    }
}

#[derive(Deserialize)]
struct Version {
    #[serde(rename = "jsonversion")]
    version: String,
}

#[derive(Deserialize)]
struct Report {
    interfaces: Vec<Interface>,
}

#[derive(Deserialize)]
struct Interface {
    name: String,
    created: Moment,
    updated: Moment,
    traffic: Traffic,
}

/// Has only the kind of rows that was asked for.
#[derive(Deserialize)]
#[serde(default)]
#[derive(Default)]
struct Traffic {
    hour: Vec<Row>,
    day: Vec<Row>,
    month: Vec<Row>,
}

/// In bytes.
#[derive(Deserialize)]
struct Row {
    #[serde(flatten)]
    moment: Moment,
    rx: u64,
    tx: u64,
}

#[derive(Deserialize)]
struct Moment {
    date: DateParts,
    time: Option<TimeParts>,
}

#[derive(Deserialize)]
struct DateParts {
    year: i16,
    month: i8,
    day: Option<i8>,
}

#[derive(Deserialize)]
struct TimeParts {
    hour: i8,
    #[serde(default)]
    minute: i8,
}

#[cfg(test)]
mod tests {
    use jiff::civil::date;

    use super::*;

    /// As vnStat 2.14 prints it, with `rows` as the traffic.
    fn report(rows: &str) -> String {
        format!(
            r#"{{"vnstatversion":"2.14","jsonversion":"2","interfaces":[{{"name":"enp34s0",
            "alias":"","created":{{"date":{{"year":2026,"month":12,"day":7}},"timestamp":1796611614}},
            "updated":{{"date":{{"year":2026,"month":12,"day":8}},"time":{{"hour":22,"minute":5}},
            "timestamp":1796767500}},"monthrotate":1,"traffic":{{"total":{{"rx":3,"tx":4}},{rows}}}}}]}}"#
        )
    }

    #[test]
    fn joins_the_reports_about_an_adapter() {
        let mut all = Vec::new();
        let hours = r#""hour":[{"id":5,"date":{"year":2026,"month":12,"day":8},
            "time":{"hour":20,"minute":0},"timestamp":1796760000,"rx":763236082,"tx":21823971126}]"#;
        add(&mut all, TrafficSpan::Hours, report(hours).as_bytes()).unwrap();
        // Without the timestamps, as before version 2.10.
        let days = r#""day":[{"id":5,"date":{"year":2026,"month":12,"day":7},"rx":1,"tx":2}]"#;
        add(&mut all, TrafficSpan::Days, report(days).as_bytes()).unwrap();
        let months = r#""month":[{"id":5,"date":{"year":2026,"month":12},"rx":3,"tx":4}]"#;
        add(&mut all, TrafficSpan::Months, report(months).as_bytes()).unwrap();

        let [counted] = &all[..] else {
            panic!("one adapter")
        };
        assert_eq!(counted.name, "enp34s0");
        let created = date(2026, 12, 7).at(0, 0, 0, 0);
        assert_eq!(counted.since, Timestamp::of_local(created));
        let updated = date(2026, 12, 8).at(22, 5, 0, 0);
        assert_eq!(counted.updated, Timestamp::of_local(updated));
        let total = |received, sent| NetworkTotal { received, sent };
        for (span, start, expected) in [
            (
                TrafficSpan::Hours,
                date(2026, 12, 8).at(20, 0, 0, 0),
                total(763_236_082, 21_823_971_126),
            ),
            (TrafficSpan::Days, created, total(1, 2)),
            (
                TrafficSpan::Months,
                date(2026, 12, 1).at(0, 0, 0, 0),
                total(3, 4),
            ),
        ] {
            assert_eq!(*counted.rows(span), [(start, expected)].into(), "{span:?}");
        }
    }

    #[test]
    fn does_not_misread_other_versions() {
        let mut all = Vec::new();
        let mut add = |json: &str| add(&mut all, TrafficSpan::Days, json.as_bytes());
        let old = r#"{"vnstatversion":"1.18","jsonversion":"1","interfaces":[{"id":"eth0"}]}"#;
        assert_eq!(add(old), Err(FailureCause::Unsupported));
        assert_eq!(add("Error"), Err(FailureCause::Malformed));
        let new = r#"{"jsonversion":"2","interfaces":[]}"#;
        assert_eq!(add(new), Ok(()));
    }

    #[test]
    fn a_date_that_does_not_exist_is_left_out() {
        let moment = |month, day| Moment {
            date: DateParts {
                year: 2026,
                month,
                day,
            },
            time: None,
        };
        assert!(VnstatTimeAdapter(moment(2, Some(30))).time().is_none());
        assert!(VnstatTimeAdapter(moment(2, None)).time().is_some());
    }
}
