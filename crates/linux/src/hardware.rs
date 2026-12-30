//! What the CPU is, and its sensors.

use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};

use monitor_core::{CoreClock, CpuCache, CpuInfo, CpuSensors, FailureCause, FailureLog};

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
        let mut info = failures
            .load("Description", DESCRIPTION, sysfs::read(DESCRIPTION))
            .map(|text| parse_cpuinfo(&text, &mut failures))
            .unwrap_or_default();
        info.architecture = sysfs::read("/proc/sys/kernel/arch")
            .ok()
            .map(|arch| arch.trim().to_owned())
            .filter(|arch| !arch.is_empty());
        let cpufreq = Path::new(CORES).join("cpu0/cpufreq");
        info.min_mhz = read_mhz(&cpufreq.join("cpuinfo_min_freq"));
        info.base_mhz = read_mhz(&cpufreq.join("base_frequency"));
        info.max_mhz = read_mhz(&cpufreq.join("cpuinfo_max_freq"));
        info.scaling_driver = fs::read_to_string(cpufreq.join("scaling_driver"))
            .ok()
            .map(|text| text.trim().to_owned())
            .filter(|text| !text.is_empty());
        info.caches = read_caches(&Path::new(CORES).join("cpu0/cache"), info.threads);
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

    /// All but the power, which has a meter of its own.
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
            power_watts: None,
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
    let mut vendor_id = None;
    let mut family = None;
    let mut model_id = None;
    let mut stepping = None;
    let mut microcode = None;
    let mut virtualization = None;
    let mut address_bits = None;
    let mut extensions = Vec::new();
    let mut threads = 0;
    let mut package = "";
    let mut packages = HashSet::new();
    let mut cores = HashSet::new();
    for line in text.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim();
        match key.trim() {
            "processor" => threads += 1,
            "model name" if model.is_none() => model = Some(short_model(value)),
            "vendor_id" if vendor_id.is_none() && !value.is_empty() => {
                vendor_id = Some(value.to_owned());
            }
            "cpu family" if family.is_none() => family = value.parse().ok(),
            "model" if model_id.is_none() => model_id = value.parse().ok(),
            "stepping" if stepping.is_none() => stepping = value.parse().ok(),
            "microcode" if microcode.is_none() && !value.is_empty() => {
                microcode = Some(value.to_owned());
            }
            "address sizes" if address_bits.is_none() => {
                address_bits = parse_address_sizes(value);
            }
            "flags" | "Features" if extensions.is_empty() => {
                let (virt, found) = parse_flags(value);
                if virtualization.is_none() {
                    virtualization = virt;
                }
                extensions = found;
            }
            "physical id" => {
                package = value;
                packages.insert(value);
            }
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
    let vendor = normalize_vendor(vendor_id.as_deref(), model.as_deref());
    CpuInfo {
        model,
        // ARM and some virtual machines do not say which threads share a core.
        cores: if cores.is_empty() {
            threads
        } else {
            cores.len() as u32
        },
        threads,
        vendor,
        vendor_id,
        packages: (!packages.is_empty()).then_some(packages.len() as u32),
        family,
        model_id,
        stepping,
        microcode,
        virtualization,
        address_bits,
        extensions,
        ..Default::default()
    }
}

fn normalize_vendor(vendor_id: Option<&str>, model: Option<&str>) -> Option<String> {
    match vendor_id {
        Some("AuthenticAMD") => return Some("AMD".to_owned()),
        Some("GenuineIntel") => return Some("Intel".to_owned()),
        Some("CentaurHauls" | "VIA VIA VIA ") => return Some("VIA".to_owned()),
        Some("HygonGenuine") => return Some("Hygon".to_owned()),
        Some(id) if id.contains("ARM") => return Some("ARM".to_owned()),
        Some(id) if id.contains("Apple") => return Some("Apple".to_owned()),
        Some(id) if id.contains("Qualcomm") => return Some("Qualcomm".to_owned()),
        _ => {}
    }
    let model = model?.to_lowercase();
    for (needle, name) in [
        ("amd", "AMD"),
        ("ryzen", "AMD"),
        ("intel", "Intel"),
        ("apple", "Apple"),
        ("qualcomm", "Qualcomm"),
        ("snapdragon", "Qualcomm"),
        ("arm", "ARM"),
    ] {
        if model.contains(needle) {
            return Some(name.to_owned());
        }
    }
    None
}

fn parse_address_sizes(text: &str) -> Option<(u32, u32)> {
    let mut parts = text.split(',').map(str::trim);
    let first = parts.next()?.split_whitespace().next()?.parse().ok()?;
    let second = parts.next()?.split_whitespace().next()?.parse().ok()?;
    Some((first, second))
}

fn parse_flags(text: &str) -> (Option<String>, Vec<String>) {
    let flags: HashSet<&str> = text.split_whitespace().collect();
    let virtualization = if flags.contains("svm") {
        Some("AMD-V (SVM)".to_owned())
    } else if flags.contains("vmx") {
        Some("Intel VT-x (VMX)".to_owned())
    } else {
        None
    };
    const EXTENSIONS: [(&[&str], &str); 12] = [
        (&["sse4_2"], "SSE4.2"),
        (&["avx"], "AVX"),
        (&["avx2"], "AVX2"),
        (&["avx512f"], "AVX-512"),
        (&["fma"], "FMA"),
        (&["aes"], "AES-NI"),
        (&["sha_ni", "sha2"], "SHA"),
        (&["bmi2"], "BMI2"),
        (&["f16c"], "F16C"),
        (&["rdrand"], "RDRAND"),
        (&["asimd", "neon"], "NEON"),
        (&["sve"], "SVE"),
    ];
    let extensions = EXTENSIONS
        .iter()
        .filter(|(keys, _)| keys.iter().any(|key| flags.contains(key)))
        .map(|(_, label)| (*label).to_owned())
        .collect();
    (virtualization, extensions)
}

fn read_mhz(path: &Path) -> Option<u32> {
    let khz: u64 = fs::read_to_string(path).ok()?.trim().parse().ok()?;
    (khz > 0).then_some((khz / 1000) as u32)
}

fn read_caches(folder: &Path, threads: u32) -> Vec<CpuCache> {
    let Ok(entries) = fs::read_dir(folder) else {
        return Vec::new();
    };
    let mut caches: Vec<CpuCache> = entries
        .filter_map(|entry| {
            let path = entry.ok()?.path();
            let name = path.file_name()?.to_str()?;
            if !name.starts_with("index") {
                return None;
            }
            let level: u32 = fs::read_to_string(path.join("level"))
                .ok()?
                .trim()
                .parse()
                .ok()?;
            let kind = fs::read_to_string(path.join("type"))
                .ok()?
                .trim()
                .to_owned();
            let size = parse_cache_size(fs::read_to_string(path.join("size")).ok()?.trim())?;
            let shared = fs::read_to_string(path.join("shared_cpu_list"))
                .ok()
                .and_then(|list| count_cpu_list(list.trim()))
                .unwrap_or(threads.max(1));
            let instances = (threads / shared.max(1)).max(1);
            Some(CpuCache {
                level,
                kind,
                size,
                instances,
            })
        })
        .collect();
    caches.sort_by(|a, b| a.level.cmp(&b.level).then_with(|| a.kind.cmp(&b.kind)));
    caches
}

fn parse_cache_size(text: &str) -> Option<u64> {
    let (digits, scale) = if let Some(digits) = text.strip_suffix('K') {
        (digits, 1024_u64)
    } else if let Some(digits) = text.strip_suffix('M') {
        (digits, 1024 * 1024)
    } else if let Some(digits) = text.strip_suffix('G') {
        (digits, 1024 * 1024 * 1024)
    } else {
        (text, 1)
    };
    digits.trim().parse::<u64>().ok()?.checked_mul(scale)
}

fn count_cpu_list(text: &str) -> Option<u32> {
    let mut count = 0_u32;
    for part in text
        .split(',')
        .map(str::trim)
        .filter(|part| !part.is_empty())
    {
        if let Some((start, end)) = part.split_once('-') {
            let start: u32 = start.parse().ok()?;
            let end: u32 = end.parse().ok()?;
            count = count.checked_add(end.checked_sub(start)? + 1)?;
        } else {
            let _: u32 = part.parse().ok()?;
            count = count.checked_add(1)?;
        }
    }
    (count > 0).then_some(count)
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

    #[test]
    fn parses_extended_cpuinfo_and_caches() {
        let text = "\
processor\t: 0
vendor_id\t: AuthenticAMD
cpu family\t: 25
model\t\t: 80
model name\t: AMD Ryzen 7 5700G with Radeon Graphics
stepping\t: 0
microcode\t: 0xa500012
physical id\t: 0
core id\t\t: 0
flags\t\t: fpu sse4_2 avx avx2 fma aes sha_ni bmi2 f16c rdrand svm
address sizes\t: 48 bits physical, 48 bits virtual
";
        let mut failures = FailureLog::default();
        let info = parse_cpuinfo(text, &mut failures);
        assert_eq!(info.vendor.as_deref(), Some("AMD"));
        assert_eq!(info.vendor_id.as_deref(), Some("AuthenticAMD"));
        assert_eq!(info.packages, Some(1));
        assert_eq!(
            (info.family, info.model_id, info.stepping),
            (Some(25), Some(80), Some(0))
        );
        assert_eq!(info.microcode.as_deref(), Some("0xa500012"));
        assert_eq!(info.virtualization.as_deref(), Some("AMD-V (SVM)"));
        assert_eq!(info.address_bits, Some((48, 48)));
        assert_eq!(
            info.extensions,
            [
                "SSE4.2", "AVX", "AVX2", "FMA", "AES-NI", "SHA", "BMI2", "F16C", "RDRAND"
            ]
        );

        assert_eq!(parse_cache_size("32K"), Some(32 * 1024));
        assert_eq!(parse_cache_size("16M"), Some(16 * 1024 * 1024));
        assert_eq!(count_cpu_list("0-15"), Some(16));
        assert_eq!(count_cpu_list("0,8"), Some(2));

        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            &[
                ("index0/level", "1"),
                ("index0/type", "Data"),
                ("index0/size", "32K"),
                ("index0/shared_cpu_list", "0,8"),
                ("index3/level", "3"),
                ("index3/type", "Unified"),
                ("index3/size", "16384K"),
                ("index3/shared_cpu_list", "0-15"),
            ],
        );
        assert_eq!(
            read_caches(dir.path(), 16),
            [
                CpuCache {
                    level: 1,
                    kind: "Data".into(),
                    size: 32 * 1024,
                    instances: 8,
                },
                CpuCache {
                    level: 3,
                    kind: "Unified".into(),
                    size: 16 * 1024 * 1024,
                    instances: 1,
                },
            ]
        );
    }
}
