//! How much time programs lose waiting for something.

use monitor_core::{FailureCause, Pressure};

use crate::sysfs;

pub(crate) const MEMORY: &str = "/proc/pressure/memory";
pub(crate) const IO: &str = "/proc/pressure/io";

/// Kernels can be built without it, or have it turned off.
pub(crate) fn read(path: &str) -> Result<Pressure, FailureCause> {
    parse(&sysfs::read(path)?).ok_or(FailureCause::Malformed)
}

fn parse(text: &str) -> Option<Pressure> {
    let average = |kind: &str| {
        let line = text.lines().find_map(|line| line.strip_prefix(kind))?;
        let value = line
            .split_ascii_whitespace()
            .find_map(|field| field.strip_prefix("avg10="))?;
        value.parse().ok()
    };
    Some(Pressure {
        some: average("some ")?,
        full: average("full ")?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_the_pressure() {
        let pressure = parse(
            "some avg10=1.50 avg60=9.00 avg300=9.00 total=99\n\
             full avg10=0.25 avg60=9.00 avg300=9.00 total=99\n",
        );
        let expected = Pressure {
            some: 1.5,
            full: 0.25,
        };
        assert_eq!(pressure, Some(expected));
        assert_eq!(parse(""), None);
    }
}
