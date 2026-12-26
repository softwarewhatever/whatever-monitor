//! What the CPU is, and its sensors.

use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};

use monitor_core::{CoreClock, CpuInfo, CpuSensors, FailureCause, FailureLog};

use crate::{
    sleep::{IdleStates, LightSleep},
    sysfs::{self, Attribute},
};

const DESCRIPTION: &str = "/proc/cpuinfo";
const SENSORS: &str = "/sys/class/hwmon";
const CORES: &str = "/sys/devices/system/cpu";

/// Drivers that report the CPU's own temperature, for AMD, Intel and ARM.
const TEMPERATURE_DRIVERS: [&str; 4] = ["k10temp", "zenpower", "coretemp", "cpu_thermal"];

/// The CPU's fixed description, read once, and its sensors, kept open to be read on every sample.
pub(crate) struct Hardware {
    pub(crate) info: Arc<CpuInfo>,
    /// The logical cores that are online.
    cores: Vec<Core>,
    limit: Attribute,
    temperature: Option<Attribute>,
    /// What could not be discovered.
    pub(crate) failures: FailureLog,
}

/// What one logical core reports.
struct Core {
    id: u32,
    clock: Attribute,
    idle_states: Result<IdleStates, FailureCause>,
}

impl Core {
    /// `cores` is the folder of all of them.
    fn open(cores: &Path, id: u32) -> Self {
        let folder = cores.join(format!("cpu{id}"));
        Self {
            id,
            clock: Attribute::open(folder.join("cpufreq/scaling_cur_freq")),
            idle_states: IdleStates::open(&folder.join("cpuidle")),
        }
    }

    fn light_sleep(&self) -> Result<LightSleep, FailureCause> {
        self.idle_states.as_ref().map_err(Clone::clone)?.read()
    }
}

impl Hardware {
    pub(crate) fn discover() -> Self {
        let mut failures = FailureLog::default();
        let info = failures
            .load("Description", DESCRIPTION, sysfs::read(DESCRIPTION))
            .map(|text| parse_cpuinfo(&text, &mut failures))
            .unwrap_or_default();
        Self {
            info: Arc::new(info),
            cores: Vec::new(),
            limit: Attribute::open("/sys/devices/system/cpu/cpu0/cpufreq/scaling_max_freq"),
            temperature: failures
                .load("Temperature", SENSORS, find_temperature())
                .map(Attribute::open),
            failures,
        }
    }

    /// Keeps open the files of the cores that are `online`. Those of a core that comes back are
    /// opened again, since the kernel may have replaced them.
    pub(crate) fn follow(&mut self, online: impl Iterator<Item = u32>) {
        self.follow_in(Path::new(CORES), online);
    }

    fn follow_in(&mut self, folder: &Path, online: impl Iterator<Item = u32>) {
        let mut known = std::mem::take(&mut self.cores);
        self.cores = online
            .map(|id| match known.iter().position(|core| core.id == id) {
                Some(index) => known.swap_remove(index),
                None => Core::open(folder, id),
            })
            .collect();
    }

    /// By logical core id, without the cores that do not report it.
    pub(crate) fn read_light_sleep(&self, failures: &mut FailureLog) -> Vec<(u32, LightSleep)> {
        let cores = self.cores.iter();
        let sleep: Vec<_> = cores
            .filter_map(|core| Some((core.id, core.light_sleep().ok()?)))
            .collect();
        if let (true, Some(first)) = (sleep.is_empty(), self.cores.first()) {
            let source = format!("{CORES}/cpu{}/cpuidle", first.id);
            failures.load("Sleep", source, first.light_sleep());
        }
        sleep
    }

    pub(crate) fn read_sensors(&self, failures: &mut FailureLog) -> CpuSensors {
        // A core that just went offline fails to read, and is left out.
        let clocks: Vec<_> = self
            .cores
            .iter()
            .filter_map(|core| {
                Some(CoreClock {
                    id: core.id,
                    mhz: core.clock.thousandths().ok()?,
                })
            })
            .collect();
        if let (true, Some(first)) = (clocks.is_empty(), self.cores.first()) {
            let clock = &first.clock;
            clock.load("Clock", clock.thousandths(), failures);
        }
        CpuSensors {
            clocks,
            limit_mhz: self
                .limit
                .load("Clock limit", self.limit.thousandths(), failures),
            temperature_celsius: self
                .temperature
                .as_ref()
                .and_then(|sensor| sensor.load("Temperature", sensor.thousandths(), failures)),
        }
    }
}

/// The numbering of hwmon devices changes between boots, so they are found by driver name.
fn find_temperature() -> Result<PathBuf, FailureCause> {
    fs::read_dir(SENSORS)?
        .filter_map(|entry| Some(entry.ok()?.path()))
        .find(|device| {
            fs::read_to_string(device.join("name"))
                .is_ok_and(|name| TEMPERATURE_DRIVERS.contains(&name.trim()))
        })
        // The first sensor of all of these is the one for the whole chip.
        .map(|device| device.join("temp1_input"))
        .ok_or(FailureCause::Missing)
}

fn parse_cpuinfo(text: &str, failures: &mut FailureLog) -> CpuInfo {
    let mut model = None;
    let mut threads = 0;
    let mut package = "";
    let mut cores = HashSet::new();
    for line in text.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim();
        match key.trim() {
            "processor" => threads += 1,
            "model name" if model.is_none() => model = Some(short_model(value)),
            "physical id" => package = value,
            "core id" => {
                cores.insert((package, value));
            }
            _ => {}
        }
    }
    if model.is_none() {
        failures.add("Model", DESCRIPTION, FailureCause::Missing);
    }
    if cores.is_empty() {
        failures.add("Physical cores", DESCRIPTION, FailureCause::Missing);
    }
    CpuInfo {
        model,
        // ARM and some virtual machines do not say which threads share a core.
        cores: if cores.is_empty() {
            threads
        } else {
            cores.len() as u32
        },
        threads,
    }
}

/// Drops what is not needed to recognize the CPU: trademarks, its graphics and its base clock.
fn short_model(name: &str) -> String {
    let name = name.replace("(R)", "").replace("(TM)", "");
    let name = name.split(" with ").next().unwrap_or_default();
    let name = name.split(" @ ").next().unwrap_or_default();
    let words = name.split_whitespace();
    let words: Vec<_> = words.filter(|word| *word != "CPU").collect();
    words.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sysfs::testing::write;

    #[test]
    fn follows_the_cores_that_are_online() {
        let folder = tempfile::tempdir().unwrap();
        let folder = folder.path();
        let set_clock = |id: u32, khz: &str| {
            let core = folder.join(format!("cpu{id}"));
            write(&core, &[("cpufreq/scaling_cur_freq", khz)]);
        };
        let clocks = |hardware: &Hardware| -> Vec<_> {
            let sensors = hardware.read_sensors(&mut FailureLog::default());
            let clocks = sensors.clocks.iter();
            clocks.map(|clock| (clock.id, clock.mhz)).collect()
        };
        let mut hardware = Hardware {
            info: Arc::default(),
            cores: Vec::new(),
            limit: Attribute::open(folder.join("limit")),
            temperature: None,
            failures: FailureLog::default(),
        };
        // Core 1 is offline, so the last id is more than the number of cores.
        set_clock(0, "1000000");
        set_clock(2, "2000000");
        hardware.follow_in(folder, [0, 2].into_iter());
        assert_eq!(clocks(&hardware), [(0, 1000.), (2, 2000.)]);

        set_clock(1, "3000000");
        hardware.follow_in(folder, [0, 1, 2].into_iter());
        assert_eq!(clocks(&hardware), [(0, 1000.), (1, 3000.), (2, 2000.)]);

        hardware.follow_in(folder, [0, 1].into_iter());
        assert_eq!(clocks(&hardware), [(0, 1000.), (1, 3000.)]);
    }

    #[test]
    fn counts_cores_and_threads() {
        // Two packages with one core of two threads each, both numbered 0.
        let thread = |id: u32, package: u32| {
            format!(
                "processor\t: {id}\nmodel name\t: AMD Ryzen 7 5700G with Radeon Graphics\n\
                 physical id\t: {package}\ncore id\t\t: 0\npower management: ts ttp\n\n"
            )
        };
        let text = [thread(0, 0), thread(1, 0), thread(2, 1), thread(3, 1)].concat();
        let mut failures = FailureLog::default();
        let info = parse_cpuinfo(&text, &mut failures);
        assert_eq!(failures.failures(), []);
        assert_eq!(info.model.as_deref(), Some("AMD Ryzen 7 5700G"));
        assert_eq!((info.cores, info.threads), (2, 4));
    }

    #[test]
    fn copes_without_a_topology_or_model() {
        let mut failures = FailureLog::default();
        let text = "processor\t: 0\nBogoMIPS\t: 48.00\n\nprocessor\t: 1\n";
        let info = parse_cpuinfo(text, &mut failures);
        assert_eq!((info.model, info.cores, info.threads), (None, 2, 2));
        let failures = failures.failures().iter();
        let failures: Vec<_> = failures.map(|failure| &*failure.what).collect();
        assert_eq!(failures, ["Model", "Physical cores"]);
    }

    #[test]
    fn shortens_model_names() {
        assert_eq!(
            short_model("Intel(R) Core(TM) i7-8700K CPU @ 3.70GHz"),
            "Intel Core i7-8700K"
        );
    }
}
