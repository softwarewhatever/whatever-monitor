//! How much power the chips of the machine use.

use std::{
    collections::VecDeque,
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, PoisonError, Weak},
    thread,
    time::{Duration, Instant},
};

use monitor_core::{FailureCause, FailureLog, Step};

use crate::sysfs::{self, Attribute};

/// Where the kernel has the energy counters of the CPU, known as RAPL. AMD's have the same name.
const COUNTERS: &str = "/sys/class/powercap";
/// Others, such as `intel-rapl-mmio`, count the same energy again.
const COUNTER_PREFIX: &str = "intel-rapl:";
const SENSORS: &str = "/sys/class/hwmon";

/// Two readings of a counter of energy, in microjoules.
struct EnergyAdapter {
    before: u64,
    after: u64,
    /// The highest value, after which it starts from zero again.
    range: u64,
    elapsed: Duration,
}

impl EnergyAdapter {
    fn watts(&self) -> Option<f32> {
        let used = match self.after.checked_sub(self.before) {
            Some(used) => used,
            None => self.range.checked_sub(self.before)? + self.after,
        };
        let watts = used as f64 / 1e6 / self.elapsed.as_secs_f64();
        watts.is_finite().then_some(watts as f32)
    }
}

/// A counter of one part of a chip.
struct Counter {
    energy: Attribute,
    range: u64,
}

/// Turns the counters of the same part, one for each chip, into the power of all of them.
struct EnergyMeter {
    counters: Vec<Counter>,
    previous: Option<(Instant, Vec<u64>)>,
    watts: Option<f32>,
}

impl EnergyMeter {
    /// `None` if nothing counts the energy of `part`, such as "package" or "dram".
    fn open(folder: &Path, part: &str) -> Option<Self> {
        let mut folders: Vec<PathBuf> = fs::read_dir(folder)
            .ok()?
            .filter_map(|entry| Some(entry.ok()?.path()))
            .filter(|path| {
                let name = path.file_name().and_then(|name| name.to_str());
                name.is_some_and(|name| name.starts_with(COUNTER_PREFIX))
            })
            // With several chips, they are called "package-0" and so on.
            .filter(|path| {
                sysfs::read(path.join("name")).is_ok_and(|name| name.trim().starts_with(part))
            })
            .collect();
        folders.sort();
        let counters: Vec<_> = folders
            .iter()
            .map(|path| Counter {
                energy: Attribute::open(path.join("energy_uj")),
                range: Attribute::open(path.join("max_energy_range_uj"))
                    .number()
                    .unwrap_or_default(),
            })
            .collect();
        (!counters.is_empty()).then_some(Self {
            counters,
            previous: None,
            watts: None,
        })
    }

    /// Since 2020, most kernels only let the administrator read them.
    fn is_readable(&self) -> bool {
        let mut counters = self.counters.iter();
        counters.all(|counter| counter.energy.number().is_ok())
    }

    /// `None` until there are two samples.
    fn sample(&mut self, step: Step, now: Instant, failures: &mut FailureLog) -> Option<f32> {
        if step == Step::TooSoon {
            return self.watts;
        }
        // Without one of them, the sum would be wrong. The first that fails tells enough.
        let counters = self.counters.iter();
        let energies: Option<Vec<u64>> = counters
            .map(|Counter { energy, .. }| energy.load("Power", energy.number(), failures))
            .collect();
        let previous = self.previous.take().filter(|_| step == Step::Delta);
        self.watts = previous
            .zip(energies.as_ref())
            .and_then(|((then, before), after)| {
                let pairs = before.iter().zip(after).zip(&self.counters);
                pairs
                    .map(|((before, after), counter)| {
                        EnergyAdapter {
                            before: *before,
                            after: *after,
                            range: counter.range,
                            elapsed: now.duration_since(then),
                        }
                        .watts()
                    })
                    .sum()
            });
        self.previous = energies.map(|energies| (now, energies));
        self.watts
    }
}

/// The latest readings of a sensor, to average them.
#[derive(Default)]
struct Readings(VecDeque<(Instant, f32)>);

impl Readings {
    const SPAN: Duration = Duration::from_secs(1);

    fn push(&mut self, now: Instant, watts: f32) {
        self.0.push_back((now, watts));
        self.forget_old(now);
    }

    fn forget_old(&mut self, now: Instant) {
        self.0
            .retain(|(then, _)| now.saturating_duration_since(*then) <= Self::SPAN);
    }

    /// `None` if there are none of the last second.
    fn average(&mut self, now: Instant) -> Option<f32> {
        self.forget_old(now);
        let sum: f32 = self.0.iter().map(|(_, watts)| watts).sum();
        (!self.0.is_empty()).then_some(sum / self.0.len() as f32)
    }
}

/// Averages a sensor that only tells the power of the latest few milliseconds, as that of an APU
/// does. Read once by a collector, it would mostly show the work of the collectors themselves,
/// which all wake up at the same time.
struct Sampler {
    input: Attribute,
    /// Whether the graphics are powered down.
    status: Attribute,
    state: Mutex<SamplerState>,
}

struct SamplerState {
    readings: Readings,
    asked: Instant,
    is_running: bool,
}

/// Those in use. The collectors of the CPU and of the graphics share the one of an APU.
static SAMPLERS: Mutex<Vec<Weak<Sampler>>> = Mutex::new(Vec::new());

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Sampler {
    /// Not a divisor of a second, or it would always meet the collectors at the same point.
    const INTERVAL: Duration = Duration::from_millis(97);
    /// Without anyone asking for this long, it stops until someone does.
    const PATIENCE: Duration = Duration::from_secs(3);

    fn shared(sensors: &Path) -> Arc<Self> {
        // Each collector gets to the same sensor by other links.
        let sensors = fs::canonicalize(sensors).unwrap_or_else(|_| sensors.to_owned());
        let input = sensors.join("power1_input");
        let mut samplers = lock(&SAMPLERS);
        samplers.retain(|sampler| sampler.strong_count() > 0);
        let mut in_use = samplers.iter().filter_map(Weak::upgrade);
        if let Some(sampler) = in_use.find(|sampler| sampler.input.path() == input) {
            return sampler;
        }
        let sampler = Arc::new(Self {
            input: Attribute::open(input),
            status: Attribute::open(sensors.join("device/power/runtime_status")),
            state: Mutex::new(SamplerState {
                readings: Readings::default(),
                asked: Instant::now(),
                is_running: false,
            }),
        });
        samplers.push(Arc::downgrade(&sampler));
        sampler
    }

    /// The average of the last second, or a single reading if there is none yet.
    fn watts(self: &Arc<Self>) -> Result<f32, FailureCause> {
        let now = Instant::now();
        let mut state = lock(&self.state);
        state.asked = now;
        if !state.is_running {
            let sampler = Arc::downgrade(self);
            let thread = thread::Builder::new().name("power-sampler".to_owned());
            // If it cannot start, single readings still work.
            state.is_running = thread.spawn(move || Self::run(&sampler)).is_ok();
        }
        let average = state.readings.average(now);
        drop(state);
        average.map_or_else(|| watts(&self.input), Ok)
    }

    fn run(sampler: &Weak<Self>) {
        loop {
            thread::sleep(Self::INTERVAL);
            let Some(sampler) = sampler.upgrade() else {
                return;
            };
            // An error is reported when a collector has no reading left.
            let reading = (!is_asleep(&sampler.status)).then(|| watts(&sampler.input));
            let now = Instant::now();
            let mut state = lock(&sampler.state);
            if let Some(Ok(watts)) = reading {
                state.readings.push(now, watts);
            }
            if now.saturating_duration_since(state.asked) > Self::PATIENCE {
                state.is_running = false;
                return;
            }
        }
    }
}

/// Reading a sensor of graphics that are powered down could wake them up.
fn is_asleep(status: &Attribute) -> bool {
    matches!(status.text().as_deref(), Ok("suspended" | "suspending"))
}

fn watts(sensor: &Attribute) -> Result<f32, FailureCause> {
    Ok((sensor.number()? as f64 / 1e6) as f32)
}

/// The power sensor of a graphics card, among those in its hwmon folder.
pub(crate) struct CardPower {
    average: Attribute,
    /// The only one that some chips have.
    input: Attribute,
    /// For an APU without an average.
    sampler: Option<Arc<Sampler>>,
}

impl CardPower {
    pub(crate) fn open(sensors: &Path) -> Self {
        let average = Attribute::open(sensors.join("power1_average"));
        let is_instant = is_apu(sensors) && average.number().is_err();
        Self {
            average,
            input: Attribute::open(sensors.join("power1_input")),
            sampler: is_instant.then(|| Sampler::shared(sensors)),
        }
    }

    fn watts(&self) -> Result<f32, FailureCause> {
        match &self.sampler {
            Some(sampler) => sampler.watts(),
            None => watts(&self.average).or_else(|_| watts(&self.input)),
        }
    }

    pub(crate) fn load(&self, failures: &mut FailureLog) -> Option<f32> {
        self.input.load("Power", self.watts(), failures)
    }
}

/// Whether the sensors in a hwmon folder of the `amdgpu` driver are those of an APU. The voltage of
/// the CPU's northbridge is only next to such a card.
pub(crate) fn is_apu(sensors: &Path) -> bool {
    sysfs::read(sensors.join("in1_label")).is_ok_and(|label| label.trim() == "vddnb")
}

/// Everything in the CPU's chip, or in all of them.
pub(crate) struct CpuPower(Source);

enum Source {
    Energy(EnergyMeter),
    /// The sensor of an APU's graphics, which is for the whole chip: the kernel says that it
    /// includes the CPU. Anyone may read it.
    Graphics {
        /// Whether the graphics are powered down.
        status: Attribute,
        power: CardPower,
    },
    Nothing,
}

impl CpuPower {
    pub(crate) fn open() -> Self {
        Self::open_in(Path::new(COUNTERS), Path::new(SENSORS))
    }

    fn open_in(counters: &Path, sensors: &Path) -> Self {
        let energy = EnergyMeter::open(counters, "package");
        Self(match energy {
            Some(energy) if energy.is_readable() => Source::Energy(energy),
            energy => match find_apu(sensors) {
                Some(apu) => Source::Graphics {
                    status: Attribute::open(apu.join("device/power/runtime_status")),
                    power: CardPower::open(&apu),
                },
                // It then says why it cannot be read.
                None => energy.map_or(Source::Nothing, Source::Energy),
            },
        })
    }

    pub(crate) fn sample(
        &mut self,
        step: Step,
        now: Instant,
        failures: &mut FailureLog,
    ) -> Option<f32> {
        match &mut self.0 {
            Source::Energy(meter) => meter.sample(step, now, failures),
            Source::Graphics { status, power } => {
                if is_asleep(status) {
                    return None;
                }
                power.load(failures)
            }
            Source::Nothing => {
                failures.add("Power", COUNTERS, FailureCause::Missing);
                None
            }
        }
    }
}

/// The hwmon folder of the graphics in the CPU, if they say how much power it uses.
fn find_apu(sensors: &Path) -> Option<PathBuf> {
    let folders = fs::read_dir(sensors).ok()?;
    folders
        .filter_map(|entry| Some(entry.ok()?.path()))
        .find(|folder| {
            sysfs::read(folder.join("name")).is_ok_and(|name| name.trim() == "amdgpu")
                && is_apu(folder)
                && ["power1_average", "power1_input"]
                    .iter()
                    .any(|file| folder.join(file).exists())
        })
}

/// The modules of memory, all together.
pub(crate) struct MemoryPower(Option<EnergyMeter>);

impl MemoryPower {
    pub(crate) fn open() -> Self {
        Self(EnergyMeter::open(Path::new(COUNTERS), "dram"))
    }

    /// That nothing measures it is normal: mostly servers do.
    pub(crate) fn sample(
        &mut self,
        step: Step,
        now: Instant,
        failures: &mut FailureLog,
    ) -> Option<f32> {
        self.0.as_mut()?.sample(step, now, failures)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sysfs::testing::write;

    fn at(start: Instant, seconds: u64) -> Instant {
        start + Duration::from_secs(seconds)
    }

    #[test]
    fn computes_power_from_energy() {
        let energy = |before, after, seconds| EnergyAdapter {
            before,
            after,
            range: 100_000_000,
            elapsed: Duration::from_secs(seconds),
        };
        assert_eq!(energy(5_000_000, 95_000_000, 2).watts(), Some(45.));
        assert_eq!(energy(95_000_000, 5_000_000, 1).watts(), Some(10.), "wraps");
        assert_eq!(energy(5, 5, 1).watts(), Some(0.));
        assert_eq!(energy(5, 5, 0).watts(), None, "no time passed");
        assert_eq!(energy(200_000_000, 5, 1).watts(), None, "not possible");
    }

    #[test]
    fn adds_up_the_chips_and_nothing_twice() {
        let folder = tempfile::tempdir().unwrap();
        let folder = folder.path();
        let count = |name: &str, part: &str, energy: &str| {
            write(
                &folder.join(name),
                &[
                    ("name", part),
                    ("energy_uj", energy),
                    ("max_energy_range_uj", "1000000000"),
                ],
            );
        };
        let count_all = |package: &str| {
            count("intel-rapl:0", "package-0", package);
            count("intel-rapl:1", "package-1", package);
            // Parts of the first, and the same chip by another way.
            count("intel-rapl:0:0", "core", package);
            count("intel-rapl:0:1", "dram", package);
            count("intel-rapl-mmio:0", "package-0", package);
        };
        count_all("1000000");
        let start = Instant::now();
        let mut failures = FailureLog::default();
        let mut cpu = CpuPower::open_in(folder, folder);
        let mut memory = EnergyMeter::open(folder, "dram").unwrap();
        assert_eq!(cpu.sample(Step::Baseline, start, &mut failures), None);
        assert_eq!(memory.sample(Step::Baseline, start, &mut failures), None);
        count_all("21000000");
        let mut both = |step, seconds| {
            let now = at(start, seconds);
            (
                cpu.sample(step, now, &mut failures),
                memory.sample(step, now, &mut failures),
            )
        };
        assert_eq!(both(Step::Delta, 2), (Some(20.), Some(10.)));
        assert_eq!(both(Step::TooSoon, 2), (Some(20.), Some(10.)));
        assert_eq!(both(Step::Baseline, 60), (None, None), "after a pause");
        assert_eq!(both(Step::Delta, 61), (Some(0.), Some(0.)));
        assert_eq!(failures.failures(), []);
    }

    #[test]
    fn an_apu_helps_out_where_the_counters_are_not_to_be_read() {
        let root = tempfile::tempdir().unwrap();
        let (counters, sensors) = (root.path().join("powercap"), root.path().join("hwmon"));
        // Without the energy, which is like not being allowed to read it.
        write(&counters, &[("intel-rapl:0/name", "package-0")]);
        write(
            &sensors,
            &[
                ("hwmon0/name", "amdgpu"),
                ("hwmon0/power1_average", "90000000"),
                ("hwmon1/name", "amdgpu"),
                ("hwmon1/in1_label", "vddnb"),
                ("hwmon1/power1_input", "28000000"),
                ("hwmon1/device/power/runtime_status", "active"),
            ],
        );
        let start = Instant::now();
        let mut failures = FailureLog::default();
        let mut power = CpuPower::open_in(&counters, &sensors);
        let watts = power.sample(Step::Baseline, start, &mut failures);
        assert_eq!(watts, Some(28.), "not that of the separate card");
        write(
            &sensors,
            &[("hwmon1/device/power/runtime_status", "suspended")],
        );
        assert_eq!(power.sample(Step::Delta, at(start, 1), &mut failures), None);
        assert_eq!(failures.failures(), []);
    }

    #[test]
    fn averages_only_the_last_second() {
        let start = Instant::now();
        let after = |millis| start + Duration::from_millis(millis);
        let mut readings = Readings::default();
        assert_eq!(readings.average(start), None);
        readings.push(after(0), 90.);
        readings.push(after(500), 10.);
        assert_eq!(readings.average(after(600)), Some(50.));
        readings.push(after(1200), 20.);
        assert_eq!(readings.average(after(1200)), Some(15.));
        assert_eq!(readings.average(after(9000)), None, "after a pause");
    }

    #[test]
    fn collectors_share_the_sampler_of_an_apu() {
        let folder = tempfile::tempdir().unwrap();
        let sensors = &folder.path().join("device/hwmon1");
        write(
            sensors,
            &[("in1_label", "vddnb"), ("power1_input", "28000000")],
        );
        let link = folder.path().join("hwmon1");
        std::os::unix::fs::symlink(sensors, &link).unwrap();
        let (cpu, graphics) = (CardPower::open(&link), CardPower::open(sensors));
        let sampler = cpu.sampler.as_ref().unwrap();
        assert!(Arc::ptr_eq(sampler, graphics.sampler.as_ref().unwrap()));
        assert_eq!(cpu.watts(), Ok(28.), "there is no average yet");
        assert!(lock(&sampler.state).is_running);
        while lock(&sampler.state).readings.0.is_empty() {
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(graphics.watts(), Ok(28.));

        write(sensors, &[("power1_average", "30000000")]);
        let averaged = CardPower::open(sensors);
        assert!(averaged.sampler.is_none(), "the driver does it");
        assert_eq!(averaged.watts(), Ok(30.));
    }

    #[test]
    fn says_why_there_is_none() {
        let root = tempfile::tempdir().unwrap();
        let counters = root.path().join("powercap");
        let nothing = root.path().join("nothing");
        let failure_in = |counters: &Path| {
            let mut failures = FailureLog::default();
            let mut power = CpuPower::open_in(counters, &nothing);
            let watts = power.sample(Step::Baseline, Instant::now(), &mut failures);
            assert_eq!(watts, None);
            assert_eq!(failures.failures().len(), 1);
            failures.failures()[0].source.to_string()
        };
        assert_eq!(failure_in(&nothing), COUNTERS);
        write(&counters, &[("intel-rapl:0/name", "package-0")]);
        assert!(failure_in(&counters).ends_with("intel-rapl:0/energy_uj"));
    }
}
