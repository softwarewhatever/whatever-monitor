//! The batteries of the machine.

use std::{fs, path::Path};

use monitor_core::{Battery, BatteryState, FailureCause, FailureLog};

use crate::disk::drives::text;

const SUPPLIES: &str = "class/power_supply";

/// None for a desktop.
pub(super) fn read(sys: &Path, failures: &mut FailureLog) -> Vec<Battery> {
    let entries = fs::read_dir(sys.join(SUPPLIES)).into_iter().flatten();
    let mut batteries: Vec<Battery> = entries
        .filter_map(|entry| {
            let path = entry.ok()?.path();
            let is = |file: &str, value: &str| text(&path, file).as_deref() == Ok(value);
            // One of a mouse or a headset only powers that.
            let is_own = is("type", "Battery") && !is("scope", "Device");
            // An empty bay for a second one.
            let is_there = !is("present", "0");
            let name = path.file_name()?.to_str()?.to_owned();
            (is_own && is_there).then(|| describe(&path, name, failures))
        })
        .collect();
    batteries.sort_by(|a, b| a.name.cmp(&b.name));
    batteries
}

/// What a battery reports that does not say its power itself, in microamperes and microvolts.
struct PowerAdapter {
    current: f32,
    voltage: f32,
}

impl PowerAdapter {
    fn microwatts(&self) -> f32 {
        self.current * self.voltage / 1e6
    }
}

fn describe(path: &Path, name: String, failures: &mut FailureLog) -> Battery {
    let number = |file: &str| -> Result<f32, FailureCause> {
        text(path, file)?
            .parse()
            .map_err(|_| FailureCause::Malformed)
    };
    // Depending on the battery, it counts in watt-hours or in ampere-hours.
    let health = || {
        let (full, design) = match number("energy_full") {
            Ok(full) => (full, number("energy_full_design")?),
            Err(_) => (number("charge_full")?, number("charge_full_design")?),
        };
        let health = full / design * 100.;
        // A new one may hold a little more than promised.
        let health = health.is_finite().then_some(health.min(100.));
        health.ok_or(FailureCause::Missing)
    };
    let state = text(path, "status").and_then(|state| match &*state {
        "Charging" => Ok(BatteryState::Charging),
        "Discharging" => Ok(BatteryState::Discharging),
        "Full" => Ok(BatteryState::Full),
        "Not charging" => Ok(BatteryState::Holding),
        _ => Err(FailureCause::Missing),
    });
    let cycles = number("cycle_count").and_then(|cycles| match cycles as u32 {
        // What drivers say when they do not know.
        0 => Err(FailureCause::Missing),
        cycles => Ok(cycles),
    });
    let power = || {
        let microwatts = match number("power_now") {
            Ok(power) => power,
            Err(_) => PowerAdapter {
                current: number("current_now")?,
                voltage: number("voltage_now")?,
            }
            .microwatts(),
        };
        // Some drivers count what goes out as negative.
        Ok(microwatts.abs() / 1e6)
    };
    let source = |what: &str, file: &str| {
        (
            format!("{what} of {name}"),
            path.join(file).display().to_string(),
        )
    };
    let (what, file) = source("Charge", "capacity");
    let charge = failures.load(what, file, number("capacity"));
    let (what, file) = source("State", "status");
    let state = failures.load(what, file, state);
    let (what, file) = source("Health", "energy_full");
    let health = failures.load(what, file, health());
    let (what, file) = source("Charge cycles", "cycle_count");
    let cycles = failures.load(what, file, cycles);
    let (what, file) = source("Power", "power_now");
    let power_watts = failures.load(what, file, power());
    Battery {
        name,
        charge,
        state,
        health,
        cycles,
        power_watts,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sysfs::testing::write;

    #[test]
    fn lists_the_batteries_of_the_machine() {
        let sys = tempfile::tempdir().unwrap();
        write(
            &sys.path().join(SUPPLIES),
            &[
                ("AC/type", "Mains"),
                ("hidpp_battery_0/type", "Battery"),
                ("hidpp_battery_0/scope", "Device"),
                ("BAT1/type", "Battery"),
                ("BAT1/present", "0"),
                ("BAT0/type", "Battery"),
                ("BAT0/present", "1"),
                ("BAT0/capacity", "82"),
                ("BAT0/status", "Not charging"),
                ("BAT0/charge_full", "4500000"),
                ("BAT0/charge_full_design", "5000000"),
                ("BAT0/cycle_count", "0"),
                ("BAT0/current_now", "-1500000"),
                ("BAT0/voltage_now", "12000000"),
            ],
        );
        let mut failures = FailureLog::default();
        let expected = Battery {
            name: "BAT0".into(),
            charge: Some(82.),
            state: Some(BatteryState::Holding),
            health: Some(90.),
            cycles: None,
            power_watts: Some(18.),
        };
        assert_eq!(read(sys.path(), &mut failures), [expected]);
        let [failure] = failures.failures() else {
            panic!("{failures:?}");
        };
        assert_eq!(failure.what, "Charge cycles of BAT0");
    }

    #[test]
    fn a_desktop_has_none_and_that_is_fine() {
        let sys = tempfile::tempdir().unwrap();
        let mut failures = FailureLog::default();
        assert_eq!(read(sys.path(), &mut failures), []);
        assert_eq!(failures.failures(), []);
    }
}
