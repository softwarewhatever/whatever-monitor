//! What only solid-state disks have: a temperature sensor, a PCIe link, and a limited life.

mod udisks;

use std::{
    fs,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

use monitor_core::{
    Cadence, Collector, DiskConnection, DiskInfo, DiskKind, Failure, FailureCause, FailureLog,
    LoadFailure, Ssd, SsdHealth, SsdInfo, SsdSnapshot, Step, TemperatureHistory, Temperatures,
};

use crate::{
    disk::drives::{self, Drives},
    pcie::LinkFiles,
    sysfs::Attribute,
};

/// Every solid-state disk. How busy and how full they are is up to the
/// [`DiskCollector`](crate::DiskCollector).
pub struct SsdCollector {
    /// Only to notice pauses: nothing needs an earlier sample, so there is no warm-up.
    cadence: Cadence,
    /// Also the other disks, with nothing to read.
    drives: Drives<Option<SsdFiles>>,
    temperatures: TemperatureHistory<SsdInfo>,
    failures: FailureLog,
}

impl SsdCollector {
    pub fn new() -> Self {
        Self {
            cadence: Cadence::new(SsdSnapshot::EVERY),
            drives: Drives::default(),
            temperatures: TemperatureHistory::default(),
            failures: FailureLog::default(),
        }
    }

    fn sample(&mut self, step: Step, mut snapshot: SsdSnapshot) -> SsdSnapshot {
        if step == Step::Baseline {
            self.temperatures.mark_gap();
        }
        if step != Step::TooSoon {
            self.temperatures.push(snapshot.measured_temperatures());
        }
        snapshot.set_temperatures(&self.temperatures);
        snapshot
    }
}

impl Default for SsdCollector {
    fn default() -> Self {
        Self::new()
    }
}

impl LoadFailure for SsdCollector {
    fn load_failures(&self) -> Vec<Failure> {
        // What each disk is was up to the other collector, and so are the failures about that.
        let ssds = self.drives.iter().filter_map(|drive| drive.state.as_ref());
        ssds.flat_map(|ssd| [&ssd.lasting_failures, &ssd.health.failures])
            .chain([&self.failures])
            .flat_map(FailureLog::failures)
            .cloned()
            .collect()
    }
}

impl Collector for SsdCollector {
    type Output = SsdSnapshot;

    fn interval(&self) -> Duration {
        SsdSnapshot::EVERY
    }

    fn collect(&mut self) -> SsdSnapshot {
        let now = Instant::now();
        let step = self.cadence.step(now);
        self.failures.clear();
        let failures = &mut self.failures;
        self.drives.refresh(failures, |path, info| {
            (info.kind == Some(DiskKind::Ssd)).then(|| SsdFiles::open(path, info))
        });
        let ssds = self.drives.iter_mut().filter_map(|drive| {
            let ssd = drive.state.as_mut()?;
            ssd.health.refresh(now, &drive.info);
            Some(ssd.read(failures))
        });
        let snapshot = SsdSnapshot {
            ssds: ssds.collect(),
        };
        self.sample(step, snapshot)
    }
}

struct SsdFiles {
    info: Arc<SsdInfo>,
    temperature: Option<Attribute>,
    link: Option<LinkFiles>,
    health: HealthReader,
    /// Of what is read only once.
    lasting_failures: FailureLog,
}

impl SsdFiles {
    fn open(path: &Path, disk: &DiskInfo) -> Self {
        let name = &disk.name;
        let mut failures = FailureLog::default();
        let device = find_device(path);
        let sensors = find_sensors(&device);
        let source = device.join("hwmon").display().to_string();
        let sensors = failures.load(format!("Temperature of {name}"), source, sensors);
        let limit = sensors.as_ref().and_then(|sensors| {
            let limit = Attribute::open(sensors.join("temp1_max"));
            let what = format!("Temperature limit of {name}");
            limit.load(what, read_limit(&limit), &mut failures)
        });
        let firmware = match disk.connection {
            Some(DiskConnection::Nvme) => Some(drives::text(&device, "firmware_rev")),
            // The kernel cuts it short after 4 letters.
            Some(DiskConnection::Sata) => Some(
                drives::udev_property(path, "ID_REVISION")
                    .map_or_else(|| drives::text(&device, "rev"), Ok),
            ),
            // That of whatever is in between.
            _ => None,
        };
        let firmware = firmware.and_then(|firmware| {
            let source = device.display().to_string();
            failures.load(format!("Firmware of {name}"), source, firmware)
        });
        Self {
            info: Arc::new(SsdInfo {
                name: name.clone(),
                firmware,
                temperature_limit_celsius: limit,
            }),
            temperature: sensors.map(|sensors| Attribute::open(sensors.join("temp1_input"))),
            link: (disk.connection == Some(DiskConnection::Nvme))
                .then(|| LinkFiles::open(&device.join("device"))),
            health: HealthReader::default(),
            lasting_failures: failures,
        }
    }

    fn read(&self, failures: &mut FailureLog) -> Ssd {
        let name = &self.info.name;
        Ssd {
            info: self.info.clone(),
            temperature_celsius: self.temperature.as_ref().and_then(|sensor| {
                let what = format!("Temperature of {name}");
                sensor.load(what, sensor.thousandths(), failures)
            }),
            temperatures: Temperatures::default(),
            pcie: self
                .link
                .as_ref()
                .and_then(|link| link.load(format!("PCIe link of {name}"), failures)),
            health: self.health.latest.clone(),
        }
    }
}

/// The folder of the device behind a disk.
fn find_device(path: &Path) -> PathBuf {
    let device = path.join("device");
    // One that can be reached in several ways has a controller for each. Any will do.
    let is_controller = |path: &PathBuf| path.join("transport").exists();
    if is_controller(&device) {
        return device;
    }
    let entries = fs::read_dir(&device).into_iter().flatten().flatten();
    let controller = entries.map(|entry| entry.path()).find(is_controller);
    controller.unwrap_or(device)
}

/// The numbering of hwmon devices changes between boots, but a disk has only one. Some drivers put it
/// in a folder of its own.
fn find_sensors(device: &Path) -> Result<PathBuf, FailureCause> {
    [device.to_owned(), device.join("hwmon")]
        .iter()
        .flat_map(|folder| fs::read_dir(folder).into_iter().flatten().flatten())
        .map(|entry| entry.path())
        .find(|sensors| sensors.join("temp1_input").exists())
        .ok_or(FailureCause::Missing)
}

fn read_limit(file: &Attribute) -> Result<f32, FailureCause> {
    // A disk without a limit has one of thousands of degrees.
    const PLAUSIBLE: std::ops::Range<f32> = 1. ..200.;
    let limit = file.thousandths()?;
    let limit = Some(limit).filter(|limit| PLAUSIBLE.contains(limit));
    limit.ok_or(FailureCause::Missing)
}

/// Asks for the health of one disk from time to time, and remembers it.
#[derive(Default)]
struct HealthReader {
    asked: Option<Instant>,
    latest: Option<SsdHealth>,
    /// Of the last time.
    failures: FailureLog,
}

impl HealthReader {
    /// The service that is asked only looks every ten minutes itself.
    const INTERVAL: Duration = Duration::from_secs(60);

    fn refresh(&mut self, now: Instant, disk: &DiskInfo) {
        let is_recent = |asked| now.duration_since(asked) < Self::INTERVAL;
        if self.asked.is_some_and(is_recent) {
            return;
        }
        self.asked = Some(now);
        self.failures.clear();
        self.latest = udisks::load_health(disk, &mut self.failures);
    }
}

#[cfg(test)]
mod tests {
    use monitor_core::{PcieLink, PcieLinks};

    use super::*;
    use crate::disk::drives::testing::Machine;

    fn open(machine: &Machine) -> (Vec<Ssd>, FailureLog) {
        let mut drives = machine.drives();
        let mut failures = FailureLog::default();
        drives.refresh(&mut failures, SsdFiles::open);
        let ssds = drives.iter().map(|drive| drive.state.read(&mut failures));
        let ssds = ssds.collect();
        for drive in drives.iter() {
            for failure in drive.state.lasting_failures.failures() {
                let Failure {
                    what,
                    source,
                    cause,
                } = failure.clone();
                failures.add(what, source, cause);
            }
        }
        (ssds, failures)
    }

    fn missing(failures: &FailureLog) -> Vec<&str> {
        let failures = failures.failures().iter();
        failures.map(|failure| &*failure.what).collect()
    }

    #[test]
    fn a_pause_leaves_one_gap_in_the_temperatures() {
        let warm = |celsius| SsdSnapshot {
            ssds: vec![Ssd {
                temperature_celsius: Some(celsius),
                ..Default::default()
            }],
        };
        let mut collector = SsdCollector::new();
        collector.sample(Step::Baseline, warm(30.));
        collector.sample(Step::Delta, warm(31.));
        collector.sample(Step::TooSoon, warm(32.));
        let last = collector.sample(Step::Baseline, warm(33.));
        let temperatures = &last.ssds[0].temperatures;
        assert_eq!(
            *temperatures.samples,
            [Some(30.), Some(31.), None, Some(33.)]
        );
        assert_eq!(temperatures.end, 4);
    }

    /// What a WD_BLACK SN770 reports.
    #[test]
    fn reads_an_nvme_disk() {
        let machine = Machine::new();
        machine.add(
            "devices/pci0/nvme/nvme0/nvme0n1",
            &[
                ("size", "2"),
                ("queue/rotational", "0"),
                ("device/model", "WD_BLACK SN770 1TB"),
                ("device/firmware_rev", "731100WD"),
                ("device/transport", "pcie"),
                ("device/hwmon0/temp1_input", "27850"),
                ("device/hwmon0/temp1_max", "83850"),
                ("device/device/current_link_speed", "8.0 GT/s PCIe"),
                ("device/device/current_link_width", "4"),
                ("device/device/max_link_speed", "16.0 GT/s PCIe"),
                ("device/device/max_link_width", "4"),
            ],
        );
        let (ssds, failures) = open(&machine);
        let link = |speed| PcieLink { speed, lanes: 4 };
        let expected = Ssd {
            info: SsdInfo {
                name: "nvme0n1".into(),
                firmware: Some("731100WD".into()),
                temperature_limit_celsius: Some(83.85),
            }
            .into(),
            temperature_celsius: Some(27.85),
            temperatures: Temperatures::default(),
            pcie: Some(PcieLinks {
                current: link(8.),
                max: link(16.),
            }),
            health: None,
        };
        assert_eq!(ssds, [expected]);
        assert_eq!(failures.failures(), []);
    }

    #[test]
    fn finds_the_controller_of_a_disk_that_has_several() {
        let machine = Machine::new();
        machine.add(
            "devices/virtual/nvme-subsystem/nvme-subsys0/nvme0n1",
            &[
                ("size", "2"),
                ("device/model", "Disk"),
                ("device/nvme0/transport", "pcie"),
                ("device/nvme0/firmware_rev", "1"),
                ("device/nvme0/hwmon3/temp1_input", "30000"),
                ("device/nvme0/hwmon3/temp1_max", "65261850"),
            ],
        );
        let (ssds, failures) = open(&machine);
        assert_eq!(ssds[0].info.firmware.as_deref(), Some("1"));
        assert_eq!(ssds[0].temperature_celsius, Some(30.));
        assert_eq!(ssds[0].info.temperature_limit_celsius, None);
        assert_eq!(missing(&failures), ["Temperature limit of nvme0n1"]);
    }

    #[test]
    fn what_is_not_reported_is_a_failure() {
        let machine = Machine::new();
        machine.add(
            "devices/pci0/ata1/sda",
            &[("size", "2"), ("device/vendor", "ATA")],
        );
        let (ssds, failures) = open(&machine);
        assert_eq!(ssds[0].temperature_celsius, None);
        assert_eq!(ssds[0].pcie, None, "it is connected through SATA");
        assert_eq!(
            missing(&failures),
            ["Temperature of sda", "Firmware of sda"]
        );
    }

    /// Run it with `--ignored --nocapture` to see what this machine reports, and how long it takes.
    #[test]
    #[ignore = "depends on the machine"]
    fn shows_this_machine() {
        let mut collector = SsdCollector::new();
        for _ in 0..2 {
            let start = Instant::now();
            let snapshot = collector.collect();
            println!("{:?}: {snapshot:#?}", start.elapsed());
            println!("{:#?}", collector.load_failures());
        }
    }
}
