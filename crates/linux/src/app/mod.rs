//! The apps that are open. An app is every process that the desktop started for it, however many
//! windows or helpers it has.

mod control;
mod names;
mod traffic;
mod units;

use std::{
    collections::{BTreeSet, HashMap},
    fs, mem,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use monitor_core::{
    AppInfo, AppListSnapshot, Cadence, Collector, Failure, FailureCause, FailureLog, LiveApp,
    LoadFailure, NetworkRates, ProcessState, Step,
};

use crate::{gpu::UsageMeter, process::read_stat};
use names::{DesktopEntries, Identity};
use traffic::{Exchanged, Traffic, TrafficMeter};
use units::{Unit, if_there};

pub use control::control_app;

/// What every open app uses, busiest first.
pub struct AppCollector {
    cadence: Cadence,
    folder: PathBuf,
    /// Which app each unit belongs to, or `None` if it is not an app. By the name of the unit.
    identities: HashMap<String, Option<Identity>>,
    /// When the CPU time was last read, and that of each unit in microseconds.
    previous: Option<(Instant, HashMap<PathBuf, u64>)>,
    gpu: UsageMeter,
    traffic: TrafficMeter,
    latest: AppListSnapshot,
    /// Of what is read only once.
    lasting_failures: FailureLog,
    failures: FailureLog,
}

impl AppCollector {
    pub fn new() -> Self {
        let mut lasting_failures = FailureLog::default();
        // Loading it would take a program in the kernel, which only root may add.
        lasting_failures.add(
            "Network usage over UDP, such as QUIC",
            traffic::SOURCE,
            FailureCause::Unsupported,
        );
        Self {
            cadence: Cadence::new(Duration::from_secs(2)),
            folder: units::apps_folder(),
            identities: HashMap::new(),
            previous: None,
            gpu: UsageMeter::new(),
            traffic: TrafficMeter::default(),
            latest: AppListSnapshot::default(),
            lasting_failures,
            failures: FailureLog::default(),
        }
    }

    /// The units of each app.
    fn find_apps(&mut self) -> Vec<(Identity, Vec<Unit>)> {
        let source = self.folder.display().to_string();
        let units = units::find(&self.folder);
        let units = self
            .failures
            .load("Apps", source, units)
            .unwrap_or_default();

        let mut known = mem::take(&mut self.identities);
        // Read only when something was opened, which may have been installed just before.
        let mut entries: Option<DesktopEntries> = None;
        let mut apps: Vec<(Identity, Vec<Unit>)> = Vec::new();
        for unit in units {
            let identity = known.remove(&unit.name).unwrap_or_else(|| {
                let failures = &mut self.lasting_failures;
                let entries = entries.get_or_insert_with(|| DesktopEntries::load(failures));
                entries.identify(&unit.name, failures)
            });
            self.identities.insert(unit.name.clone(), identity.clone());
            let Some(identity) = identity else {
                continue;
            };
            match apps.iter_mut().find(|(app, _)| app.id == identity.id) {
                Some((_, units)) => units.push(unit),
                None => apps.push((identity, vec![unit])),
            }
        }
        apps
    }

    /// The CPU usage of each app in percent of one core.
    fn cpu(
        &mut self,
        step: Step,
        now: Instant,
        apps: &[(Identity, Vec<Unit>)],
    ) -> Vec<Option<f32>> {
        let previous = self.previous.take().filter(|_| step == Step::Delta);
        let mut times = HashMap::new();
        let mut unreadable = None;
        let mut usages = Vec::with_capacity(apps.len());
        for (_, units) in apps {
            let mut used = Some(0);
            for unit in units {
                match cpu_time(&unit.folder) {
                    Ok(Some(time)) => {
                        let before = previous.as_ref().map(|(_, times)| {
                            // One that is new has done everything since then.
                            times.get(&unit.folder).copied().unwrap_or(0)
                        });
                        used = used
                            .zip(before)
                            .map(|(used, before)| used + time.saturating_sub(before));
                        times.insert(unit.folder.clone(), time);
                    }
                    Ok(None) => {}
                    Err(cause) => {
                        used = None;
                        unreadable.get_or_insert((unit.folder.join(CPU), cause));
                    }
                }
            }
            let elapsed = previous.as_ref().map(|(then, _)| now.duration_since(*then));
            usages.push(
                used.zip(elapsed).map(|(used, elapsed)| {
                    (used as f64 / elapsed.as_micros() as f64 * 100.) as f32
                }),
            );
        }
        if let Some((path, cause)) = unreadable {
            self.failures
                .add("CPU usage of apps", path.display().to_string(), cause);
        }
        self.previous = Some((now, times));
        usages
    }

    fn memory(&mut self, apps: &[(Identity, Vec<Unit>)]) -> Vec<Option<u64>> {
        let mut unreadable = None;
        let memory = |(_, units): &(Identity, Vec<Unit>)| {
            units
                .iter()
                .try_fold(0, |sum, unit| match memory_used(&unit.folder) {
                    Ok(used) => Some(sum + used.unwrap_or(0)),
                    Err(cause) => {
                        unreadable.get_or_insert((unit.folder.join(MEMORY), cause));
                        None
                    }
                })
        };
        let memory = apps.iter().map(memory).collect();
        if let Some((path, cause)) = unreadable {
            self.failures
                .add("Memory of apps", path.display().to_string(), cause);
        }
        memory
    }

    fn gpu(
        &mut self,
        step: Step,
        now: Instant,
        apps: &[(Identity, Vec<Unit>)],
    ) -> Vec<Option<f32>> {
        let processes = |(index, (_, units)): (usize, &(Identity, Vec<Unit>))| {
            let processes = units.iter().flat_map(|unit| unit.processes.clone());
            processes
                .map(move |process| (process, index))
                .collect::<Vec<_>>()
        };
        let owners = apps.iter().enumerate().flat_map(processes).collect();
        let usage = self.gpu.sample(step, now, &owners);
        if step == Step::Delta && usage.is_none() && !apps.is_empty() {
            let cause = FailureCause::Missing;
            self.failures
                .add("GPU usage of apps", UsageMeter::SOURCE, cause);
        }
        (0..apps.len())
            .map(|index| Some(usage.as_ref()?.get(&index).copied().unwrap_or(0.)))
            .collect()
    }
}

impl Default for AppCollector {
    fn default() -> Self {
        Self::new()
    }
}

impl LoadFailure for AppCollector {
    fn load_failures(&self) -> Vec<Failure> {
        [&self.lasting_failures, &self.failures]
            .into_iter()
            .flat_map(FailureLog::failures)
            .cloned()
            .collect()
    }
}

impl Collector for AppCollector {
    type Output = AppListSnapshot;

    fn interval(&self) -> Duration {
        self.cadence.interval()
    }

    fn collect(&mut self) -> AppListSnapshot {
        let now = Instant::now();
        let step = self.cadence.step(now);
        if step == Step::TooSoon {
            return self.latest.clone();
        }
        self.failures.clear();
        let found = self.find_apps();
        let cpu = self.cpu(step, now, &found);
        let memory = self.memory(&found);
        let gpu = self.gpu(step, now, &found);
        let exchanged = self.traffic.sample(step, now);
        let exchanged = self
            .failures
            .load("Network usage of apps", traffic::SOURCE, exchanged)
            .flatten();

        let mut apps: Vec<_> = found
            .into_iter()
            .enumerate()
            .map(|(index, (identity, units))| {
                let processes: BTreeSet<u32> = units
                    .iter()
                    .flat_map(|unit| unit.processes.clone())
                    .collect();
                AppInfo {
                    id: identity.id,
                    name: identity.name,
                    processes: processes.len() as u32,
                    pids: Some(processes.iter().copied().collect()),
                    cpu: cpu[index],
                    memory: memory[index],
                    gpu: gpu[index],
                    network: exchanged.as_ref().map(|exchanged| rates(exchanged, &units)),
                    live: Some(live(&processes)),
                }
            })
            .collect();
        sort_busiest_first(&mut apps);
        self.latest = AppListSnapshot { apps };
        self.latest.clone()
    }
}

const CPU: &str = "cpu.stat";
const MEMORY: &str = "memory.current";
const MEMORY_PARTS: &str = "memory.stat";

/// In microseconds, since the unit started. `None` if it is gone.
fn cpu_time(unit: &Path) -> Result<Option<u64>, FailureCause> {
    let Some(text) = if_there(fs::read_to_string(unit.join(CPU)))? else {
        return Ok(None);
    };
    let time = value(&text, "usage_usec").ok_or(FailureCause::Malformed)?;
    Ok(Some(time))
}

/// In bytes. `None` if the unit is gone.
fn memory_used(unit: &Path) -> Result<Option<u64>, FailureCause> {
    let total = if_there(fs::read_to_string(unit.join(MEMORY)))?;
    let parts = if_there(fs::read_to_string(unit.join(MEMORY_PARTS)))?;
    let (Some(total), Some(parts)) = (total, parts) else {
        // The unit may be there without them, if the system does not measure memory.
        return match unit.exists() {
            true => Err(FailureCause::Missing),
            false => Ok(None),
        };
    };
    let total: u64 = total.trim().parse().map_err(|_| FailureCause::Malformed)?;
    let used = without_cache(total, &parts).ok_or(FailureCause::Malformed)?;
    Ok(Some(used))
}

/// The same split as on the memory page: the kernel counts shared memory as part of the files, but
/// it cannot be dropped like the rest.
fn without_cache(total: u64, parts: &str) -> Option<u64> {
    let cache = (value(parts, "file")? + value(parts, "slab_reclaimable")?)
        .saturating_sub(value(parts, "shmem")?);
    Some(total.saturating_sub(cache))
}

/// From lines with a name and a number.
fn value(text: &str, name: &str) -> Option<u64> {
    text.lines().find_map(|line| {
        let (key, value) = line.split_once(' ')?;
        (key == name).then(|| value.parse().ok())?
    })
}

fn rates(exchanged: &Exchanged, units: &[Unit]) -> NetworkRates {
    let mut traffic = Traffic::default();
    for group in units.iter().flat_map(|unit| &unit.groups) {
        traffic.add(exchanged.of(*group));
    }
    let per_second = |bytes: u64| (bytes as f64 / exchanged.elapsed.as_secs_f64()) as u64;
    NetworkRates {
        received: per_second(traffic.received),
        sent: per_second(traffic.sent),
    }
}

fn live(processes: &BTreeSet<u32>) -> LiveApp {
    // One that cannot be read has exited, or could not be acted on either.
    let stats = processes
        .iter()
        .filter_map(|pid| Some((*pid, read_stat(*pid).ok()??)));
    let mut paused = true;
    let processes: Vec<_> = stats
        .map(|(pid, stat)| {
            paused &= matches!(stat.state, ProcessState::Stopped | ProcessState::Zombie);
            (pid, stat.start_time)
        })
        .collect();
    LiveApp {
        paused: paused && !processes.is_empty(),
        processes,
    }
}

fn sort_busiest_first(apps: &mut [AppInfo]) {
    apps.sort_by(|a, b| {
        let cpu = |app: &AppInfo| app.cpu.unwrap_or(0.);
        cpu(b)
            .total_cmp(&cpu(a))
            .then(b.memory.cmp(&a.memory))
            .then(a.id.cmp(&b.id))
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sysfs::testing::write;

    #[test]
    fn leaves_out_the_cache_but_not_shared_memory() {
        let parts = "anon 50\nfile 40\nkernel 9\nshmem 10\nslab_reclaimable 4\n";
        assert_eq!(without_cache(100, parts), Some(66));
        assert_eq!(without_cache(100, "anon 50\n"), None);
    }

    /// Two units of one app, and a service.
    fn machine(folder: &Path, times: [u64; 2]) {
        for (unit, time, memory) in [
            ("app-x.y.Zed-1.scope", times[0], "100"),
            ("app-gnome-x.y.Zed-2.scope", times[1], "200"),
            ("quiet.service", 0, "900"),
        ] {
            let time = format!("usage_usec {time}\nuser_usec 1\n");
            write(
                &folder.join(unit),
                &[
                    // No process can have it.
                    ("cgroup.procs", "4194305\n"),
                    (CPU, &time),
                    (MEMORY, memory),
                    (MEMORY_PARTS, "file 30\nshmem 10\nslab_reclaimable 0\n"),
                ],
            );
        }
    }

    #[test]
    fn adds_up_the_units_of_an_app() {
        let folder = tempfile::tempdir().unwrap();
        machine(folder.path(), [1_000_000, 0]);
        let mut collector = AppCollector::new();
        collector.folder = folder.path().to_owned();
        // Known already, so that it does not matter what is installed.
        let zed = Identity {
            id: "x.y.Zed".into(),
            name: "Zed".into(),
        };
        for (unit, identity) in [
            ("app-x.y.Zed-1.scope", Some(zed.clone())),
            ("app-gnome-x.y.Zed-2.scope", Some(zed)),
            ("quiet.service", None),
        ] {
            collector.identities.insert(unit.to_owned(), identity);
        }

        let apps = collector.find_apps();
        assert_eq!(apps.len(), 1, "{apps:?}");
        assert_eq!((&*apps[0].0.id, apps[0].1.len()), ("x.y.Zed", 2));
        assert_eq!(collector.memory(&apps), [Some(260)]);

        let start = Instant::now();
        assert_eq!(collector.cpu(Step::Baseline, start, &apps), [None]);
        machine(folder.path(), [2_000_000, 500_000]);
        let later = start + Duration::from_secs(1);
        assert_eq!(collector.cpu(Step::Delta, later, &apps), [Some(150.)]);
        // After a pause it starts over.
        let much_later = start + Duration::from_secs(60);
        assert_eq!(collector.cpu(Step::Baseline, much_later, &apps), [None]);
        assert!(collector.failures.failures().is_empty());
    }

    #[test]
    fn says_what_it_could_not_read() {
        let folder = tempfile::tempdir().unwrap();
        write(
            folder.path(),
            &[("app-a-1.scope/cgroup.procs", "4194305\n")],
        );
        let mut collector = AppCollector::new();
        collector.folder = folder.path().to_owned();
        let apps = collector.find_apps();
        assert_eq!(collector.memory(&apps), [None]);
        let what = |collector: &AppCollector| -> Vec<String> {
            let failures = collector.failures.failures().iter();
            failures.map(|failure| failure.what.to_string()).collect()
        };
        assert_eq!(what(&collector), ["Memory of apps"]);

        collector.failures.clear();
        collector.folder = folder.path().join("nowhere");
        assert!(collector.find_apps().is_empty());
        assert_eq!(what(&collector), ["Apps"]);
    }

    /// Run it with `--ignored --nocapture` to see what this machine reports, and how long it takes.
    #[test]
    #[ignore = "depends on the machine"]
    fn shows_this_machine() {
        let mut collector = AppCollector::new();
        for _ in 0..4 {
            let start = Instant::now();
            let snapshot = collector.collect();
            println!("{:?}", start.elapsed());
            for app in snapshot.apps {
                let AppInfo {
                    id,
                    name,
                    processes,
                    pids,
                    cpu,
                    memory,
                    gpu,
                    network,
                    live,
                } = app;
                let memory = memory.map(|bytes| bytes >> 20);
                let paused = live.map(|live| live.paused);
                println!(
                    "  {name} ({id}): {processes} processes {pids:?}, cpu {cpu:?}, {memory:?} MiB, \
                     gpu {gpu:?}, {network:?}, paused {paused:?}"
                );
            }
            println!("{:#?}", collector.load_failures());
            std::thread::sleep(collector.interval());
        }
    }
}
