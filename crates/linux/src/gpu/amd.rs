//! AMD cards with the `amdgpu` driver, both separate and part of the CPU (APUs). The driver reports
//! them alike, and what one of them lacks is simply missing.

use std::{
    cell::OnceCell,
    fs,
    path::{Path, PathBuf},
};

use monitor_core::{
    FailureCause, FailureLog, GpuClocks, GpuEngines, GpuMemory, GpuReadings, VideoUsage, VramKind,
};

use super::{
    amd_memory,
    card::{Adapter, read_hex},
    engines::EngineLoads,
};
use crate::sysfs::Attribute;

pub(super) struct AmdGpu {
    device: PathBuf,
    /// Asked for once the card is awake, since asking would wake it up.
    vram_kind: OnceCell<Result<VramKind, FailureCause>>,
    integrated: bool,
    combined_video: bool,
    busy: Attribute,
    vram: MemoryFiles,
    /// What the driver calls GTT.
    shared: MemoryFiles,
    core_clock: Attribute,
    /// Only separate cards have this sensor.
    memory_clock: Attribute,
    core_levels: Attribute,
    memory_levels: Attribute,
    temperature: Attribute,
    power_average: Attribute,
    power_input: Attribute,
}

impl AmdGpu {
    pub(super) fn open(device: &Path) -> Self {
        let open = |name: &str| Attribute::open(device.join(name));
        let sensors = find_sensors(device);
        let sensor = |name: &str| Attribute::open(sensors.join(name));
        Self {
            device: device.to_owned(),
            vram_kind: OnceCell::new(),
            // The voltage of the CPU's northbridge, which only an APU is next to.
            integrated: sensor("in1_label").text().as_deref() == Ok("vddnb"),
            combined_video: has_combined_video(device),
            busy: open("gpu_busy_percent"),
            vram: MemoryFiles::open(device, "vram"),
            shared: MemoryFiles::open(device, "gtt"),
            core_clock: sensor("freq1_input"),
            memory_clock: sensor("freq2_input"),
            core_levels: open("pp_dpm_sclk"),
            memory_levels: open("pp_dpm_mclk"),
            temperature: sensor("temp1_input"),
            power_average: sensor("power1_average"),
            power_input: sensor("power1_input"),
        }
    }

    fn load_vram_kind(&self, failures: &mut FailureLog) -> Option<VramKind> {
        let kind = self
            .vram_kind
            .get_or_init(|| amd_memory::read_kind(&self.device));
        let source = self.device.join("drm").display().to_string();
        failures.load("Video memory type", source, kind.clone())
    }

    fn clocks(&self, failures: &mut FailureLog) -> GpuClocks {
        let sensor = |file: &Attribute| Ok((file.number()? as f64 / 1e6) as f32);
        let levels = |file: &Attribute| file.text().map(|text| Levels::parse(&text));
        // A clock is missing only if neither source has it. The levels are the one that all cards
        // should have, so theirs is the error to report.
        let current = |levels: &Result<Levels, FailureCause>| {
            let levels = levels.as_ref().map_err(Clone::clone)?;
            levels.current.ok_or(FailureCause::Missing)
        };
        let core = levels(&self.core_levels);
        let core_clock = sensor(&self.core_clock).or_else(|_: FailureCause| current(&core));
        let memory_clock = sensor(&self.memory_clock)
            .or_else(|_: FailureCause| current(&levels(&self.memory_levels)));
        let limit = core.and_then(|core| core.max.ok_or(FailureCause::Missing));
        GpuClocks {
            core_mhz: self.core_levels.load("Core clock", core_clock, failures),
            core_limit_mhz: self.core_levels.load("Core clock limit", limit, failures),
            memory_mhz: self
                .memory_levels
                .load("Memory clock", memory_clock, failures),
        }
    }
}

impl Adapter for AmdGpu {
    fn integrated(&self) -> Option<bool> {
        Some(self.integrated)
    }

    fn read(&self, loads: Option<&EngineLoads>, failures: &mut FailureLog) -> GpuReadings {
        let power = self
            .power_average
            .number()
            .or_else(|_| self.power_input.number())
            .map(|microwatts| microwatts as f32 / 1_000_000.);
        GpuReadings {
            usage: self
                .busy
                .load("Usage", self.busy.number(), failures)
                .map(|percent| percent as f32),
            engines: loads.map(|loads| engines(loads, self.combined_video)),
            vram: self.vram.load("Video memory", failures),
            vram_kind: self.load_vram_kind(failures),
            shared: self.shared.load("Shared memory", failures),
            clocks: self.clocks(failures),
            temperature_celsius: self.temperature.load(
                "Temperature",
                self.temperature.thousandths(),
                failures,
            ),
            power_watts: self.power_input.load("Power", power, failures),
        }
    }
}

fn engines(loads: &EngineLoads, combined_video: bool) -> GpuEngines {
    const DECODE: [&str; 2] = ["dec", "jpeg"];
    const ENCODE: [&str; 2] = ["enc", "enc_1"];
    GpuEngines {
        render: loads.sum(&["gfx"]),
        compute: loads.sum(&["compute"]),
        copy: loads.sum(&["dma"]),
        video: if combined_video {
            VideoUsage::Combined(loads.sum(&[DECODE, ENCODE].concat()))
        } else {
            VideoUsage::Separate {
                decode: loads.sum(&DECODE),
                encode: loads.sum(&ENCODE),
            }
        },
    }
}

/// Since version 4 (the RX 7000 series), the video engine has a single queue. The driver then counts
/// everything as encoding, even decoding.
fn has_combined_video(device: &Path) -> bool {
    ["VCN", "UVD"].iter().any(|name| {
        let version = device.join(format!("ip_discovery/die/0/{name}/0/major"));
        let version = fs::read_to_string(version).ok();
        version
            .and_then(|version| version.trim().parse::<u32>().ok())
            .is_some_and(|version| version >= 4)
    })
}

/// The numbering of hwmon devices changes between boots, but a card has only one. Without any, this
/// is a folder that has no sensors.
fn find_sensors(device: &Path) -> PathBuf {
    let sensors = device.join("hwmon");
    let mut folders = fs::read_dir(&sensors).into_iter().flatten().flatten();
    folders.next().map_or(sensors, |folder| folder.path())
}

/// Most cards have a PCIe switch of their own between the slot and the chip. The link inside always
/// claims full speed; the one that matters is the switch's.
pub(super) fn link_end(device: &Path) -> PathBuf {
    const AMD: u32 = 0x1002;
    const SWITCH_PORTS: [u32; 2] = [0x1478, 0x1479];
    let is_switch = |device: &&Path| {
        read_hex(device, "vendor") == Some(AMD)
            && read_hex(device, "device").is_some_and(|id| SWITCH_PORTS.contains(&id))
    };
    let ports = device.ancestors().skip(1).take_while(is_switch);
    ports.last().unwrap_or(device).to_owned()
}

struct MemoryFiles {
    used: Attribute,
    total: Attribute,
}

impl MemoryFiles {
    fn open(device: &Path, kind: &str) -> Self {
        let open = |what| Attribute::open(device.join(format!("mem_info_{kind}_{what}")));
        Self {
            used: open("used"),
            total: open("total"),
        }
    }

    fn load(&self, what: &'static str, failures: &mut FailureLog) -> Option<GpuMemory> {
        let memory = || {
            Ok(GpuMemory {
                used: self.used.number()?,
                total: self.total.number()?,
            })
        };
        self.used.load(what, memory(), failures)
    }
}

/// The clocks the card switches between, in MHz.
#[derive(Debug, Default, PartialEq)]
struct Levels {
    current: Option<f32>,
    max: Option<f32>,
}

impl Levels {
    /// Lines such as "1: 400Mhz *", where the asterisk marks the current one.
    fn parse(text: &str) -> Self {
        let mut levels = Self::default();
        for line in text.lines() {
            let mut fields = line.split_ascii_whitespace().skip(1);
            let mhz = fields.next().and_then(|field| {
                let digits = field.trim_end_matches(|c: char| !c.is_ascii_digit());
                digits.parse::<f32>().ok()
            });
            if fields.next() == Some("*") {
                levels.current = mhz;
            }
            levels.max = levels.max.into_iter().chain(mhz).reduce(f32::max);
        }
        levels
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sysfs::testing::write;

    /// What a Ryzen 7 5700G reports.
    #[test]
    fn reads_an_apu() {
        let folder = tempfile::tempdir().unwrap();
        write(
            folder.path(),
            &[
                ("gpu_busy_percent", "7"),
                ("mem_info_vram_used", "2186596352"),
                ("mem_info_vram_total", "4294967296"),
                ("mem_info_gtt_used", "266186752"),
                ("mem_info_gtt_total", "14644482048"),
                ("pp_dpm_sclk", "0: 200Mhz \n1: 400Mhz *\n2: 2000Mhz "),
                ("pp_dpm_mclk", "3: 1600Mhz *"),
                ("hwmon/hwmon1/in1_label", "vddnb"),
                ("hwmon/hwmon1/freq1_input", "413000000"),
                ("hwmon/hwmon1/temp1_input", "26000"),
                ("hwmon/hwmon1/power1_input", "47000000"),
                ("ip_discovery/die/0/UVD/0/major", "2"),
            ],
        );
        let gpu = AmdGpu::open(folder.path());
        assert_eq!(gpu.integrated(), Some(true));
        let loads = EngineLoads::new(&[("gfx", 6.), ("dec", 2.), ("jpeg", 1.), ("enc", 4.)]);
        let expected = GpuReadings {
            usage: Some(7.),
            engines: Some(GpuEngines {
                render: 6.,
                compute: 0.,
                copy: 0.,
                video: VideoUsage::Separate {
                    decode: 3.,
                    encode: 4.,
                },
            }),
            vram: Some(GpuMemory {
                used: 2186596352,
                total: 4294967296,
            }),
            // Asking takes a real card.
            vram_kind: None,
            shared: Some(GpuMemory {
                used: 266186752,
                total: 14644482048,
            }),
            clocks: GpuClocks {
                core_mhz: Some(413.),
                core_limit_mhz: Some(2000.),
                memory_mhz: Some(1600.),
            },
            temperature_celsius: Some(26.),
            power_watts: Some(47.),
        };
        let mut failures = FailureLog::default();
        assert_eq!(gpu.read(Some(&loads), &mut failures), expected);
        // A fake card has no driver to ask.
        let missing = failures.failures().iter().map(|failure| &*failure.what);
        assert_eq!(missing.collect::<Vec<_>>(), ["Video memory type"]);
    }

    #[test]
    fn reads_a_separate_card_with_a_combined_video_engine() {
        let folder = tempfile::tempdir().unwrap();
        write(
            folder.path(),
            &[
                ("pp_dpm_mclk", "0: 96Mhz *\n1: 1249Mhz"),
                ("hwmon/hwmon3/freq2_input", "1249000000"),
                ("ip_discovery/die/0/VCN/0/major", "4"),
            ],
        );
        let gpu = AmdGpu::open(folder.path());
        assert_eq!(gpu.integrated(), Some(false));
        let loads = EngineLoads::new(&[("enc", 8.)]);
        let readings = gpu.read(Some(&loads), &mut FailureLog::default());
        let engines = readings.engines.unwrap();
        assert_eq!(engines.video, VideoUsage::Combined(8.));
        assert_eq!(readings.clocks.memory_mhz, Some(1249.), "the sensor's");
    }

    #[test]
    fn what_is_not_reported_is_not_zero() {
        let folder = tempfile::tempdir().unwrap();
        let mut failures = FailureLog::default();
        let readings = AmdGpu::open(folder.path()).read(None, &mut failures);
        assert_eq!(readings, GpuReadings::default());
        let missing = failures.failures().iter().map(|failure| &*failure.what);
        assert_eq!(
            missing.collect::<Vec<_>>(),
            [
                "Usage",
                "Video memory",
                "Video memory type",
                "Shared memory",
                "Core clock",
                "Core clock limit",
                "Memory clock",
                "Temperature",
                "Power",
            ]
        );
    }

    #[test]
    fn the_link_is_the_one_to_the_slot() {
        let root = tempfile::tempdir().unwrap();
        let slot = root.path().join("0000:00:01.1");
        let upstream = slot.join("0000:01:00.0");
        let chip = upstream.join("0000:02:00.0/0000:03:00.0");
        write(&slot, &[("vendor", "0x1022"), ("device", "0x1453")]);
        write(&upstream, &[("vendor", "0x1002"), ("device", "0x1478")]);
        write(
            &upstream.join("0000:02:00.0"),
            &[("vendor", "0x1002"), ("device", "0x1479")],
        );
        write(&chip, &[("vendor", "0x1002"), ("device", "0x73bf")]);
        assert_eq!(link_end(&chip), upstream);

        // Without a switch.
        let direct = slot.join("0000:04:00.0");
        write(&direct, &[("vendor", "0x1002"), ("device", "0x1638")]);
        assert_eq!(link_end(&direct), direct);
    }

    #[test]
    fn parses_the_clock_levels() {
        let levels = Levels::parse("0: 500Mhz \n1: 2000Mhz *\n2: 1800Mhz ");
        let expected = Levels {
            current: Some(2000.),
            max: Some(2000.),
        };
        assert_eq!(levels, expected);
        assert_eq!(Levels::parse(""), Levels::default());
    }
}
