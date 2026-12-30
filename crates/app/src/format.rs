use gpui::SharedString;
use jiff::{ZonedDateTime, tz::TimeZone};
use monitor_core::{
    CpuInfo, CpuSensors, DiskConnection, DiskInfo, DiskKind, Gpu, MemoryInfo, MemoryModule,
    PcieLink, Timestamp, TrafficSpan, VramKind,
};

pub fn bytes(bytes: u64) -> SharedString {
    const UNITS: [&str; 4] = ["KiB", "MiB", "GiB", "TiB"];
    let mut value = bytes as f64 / 1024.;
    let mut unit = 0;
    // 1023.95 would round up to "1024.0".
    while value >= 1023.95 && unit + 1 < UNITS.len() {
        value /= 1024.;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit]).into()
}

/// "4 KiB", for a number that is a round one: "4.0 KiB" would only be longer.
pub fn round_bytes(bytes: u64) -> SharedString {
    self::bytes(bytes).replacen(".0 ", " ", 1).into()
}

pub fn bytes_per_second(rate: u64) -> SharedString {
    format!("{}/s", bytes(rate)).into()
}

/// "12.1 of 27.3 GiB", with the unit twice if they differ.
pub fn part_of(part: u64, whole: u64) -> SharedString {
    let (part, whole) = (bytes(part), bytes(whole));
    let unit = |size: &SharedString| size.split_once(' ').map(|(_, unit)| unit.to_owned());
    match part.split_once(' ') {
        Some((number, _)) if unit(&part) == unit(&whole) => format!("{number} of {whole}").into(),
        _ => format!("{part} of {whole}").into(),
    }
}

/// "2 d 5 h", "5 h 12 min" or "12 min". Only the two largest units matter.
pub fn duration(seconds: u64) -> SharedString {
    let minutes = seconds / 60;
    let (days, hours, minutes) = (minutes / (24 * 60), minutes / 60 % 24, minutes % 60);
    if days > 0 {
        format!("{days} d {hours} h").into()
    } else if hours > 0 {
        format!("{hours} h {minutes} min").into()
    } else {
        format!("{minutes} min").into()
    }
}

/// "100 Mbit/s", "2.5 Gbit/s"
pub fn link_speed(mbps: u32) -> SharedString {
    if mbps >= 1000 {
        format!("{} Gbit/s", mbps as f32 / 1000.).into()
    } else {
        format!("{mbps} Mbit/s").into()
    }
}

/// A percentage, or a dash while there is no measurement.
pub fn percent(value: Option<f32>, decimals: usize) -> SharedString {
    or_dash(value.map(|value| format!("{value:.decimals$}%").into()))
}

/// "38 °C", or a dash while there is no measurement.
pub fn celsius(value: Option<f32>) -> SharedString {
    or_dash(value.map(|value| format!("{value:.0} °C").into()))
}

/// "28 W" or "4.7 W", or a dash while there is no measurement.
pub fn watts(value: Option<f32>) -> SharedString {
    or_dash(value.map(|value| {
        // 9.95 would round up to "10.0".
        let decimals = if value < 9.95 { 1 } else { 0 };
        format!("{value:.decimals$} W").into()
    }))
}

/// A dash stands for what was not measured.
pub fn or_dash(value: Option<SharedString>) -> SharedString {
    value.unwrap_or_else(|| "–".into())
}

/// "1 process", "2 processes"
pub fn count(count: u32, one: &str, many: &str) -> SharedString {
    format!("{count} {}", if count == 1 { one } else { many }).into()
}

pub fn gigahertz(mhz: f32) -> SharedString {
    format!("{:.1} GHz", mhz / 1000.).into()
}

/// "3.7 of 4.7 GHz · 38 °C · 28 W", without the parts this machine does not report.
pub fn cpu_sensors(sensors: &CpuSensors) -> SharedString {
    clock_and_sensors(
        sensors.average_mhz(),
        sensors.limit_mhz,
        sensors.temperature_celsius,
        sensors.power_watts,
    )
}

/// The same for a graphics card's core. Without the power, if it is not only its own.
pub fn gpu_sensors(gpu: &Gpu) -> SharedString {
    let readings = &gpu.readings;
    clock_and_sensors(
        readings.clocks.core_mhz,
        readings.clocks.core_limit_mhz,
        readings.temperature_celsius,
        readings.power_watts.filter(|_| !gpu.shares_power()),
    )
}

/// The speed of the memory a graphics card uses, in transfers like on the memory page, or else its
/// clock if how many it makes per cycle is not known.
pub fn vram_speed(mhz: f32, kind: Option<VramKind>, integrated: Option<bool>) -> SharedString {
    let transfers = match kind {
        Some(kind) => kind.transfers_per_clock(),
        // Older recordings lack the kind, but an integrated card uses the RAM, which is mostly DDR.
        None => (integrated == Some(true)).then_some(2),
    };
    match transfers {
        Some(transfers) => format!("{:.0} MT/s", mhz * transfers as f32).into(),
        None => format!("{mhz:.0} MHz").into(),
    }
}

fn clock_and_sensors(
    mhz: Option<f32>,
    limit_mhz: Option<f32>,
    celsius: Option<f32>,
    watts: Option<f32>,
) -> SharedString {
    let clock = mhz.map(|mhz| {
        let ghz = mhz / 1000.;
        match limit_mhz {
            Some(limit) => format!("{ghz:.1} of {}", gigahertz(limit)),
            None => gigahertz(mhz).into(),
        }
    });
    let temperature = celsius.map(|celsius| format!("{celsius:.0} °C"));
    let power = watts.map(|watts| self::watts(Some(watts)).into());
    join([clock, temperature, power])
}

/// "4.0 ×16", or with the speed if no version of PCIe has it.
pub fn pcie(link: PcieLink) -> SharedString {
    let PcieLink { speed, lanes } = link;
    match link.generation() {
        Some(generation) => format!("{generation}.0 ×{lanes}").into(),
        None => format!("{speed} GT/s ×{lanes}").into(),
    }
}

/// "AMD Ryzen 7 5700G · 8 cores, 16 threads"
pub fn cpu_info(info: &CpuInfo) -> SharedString {
    let layout = format!("{} cores, {} threads", info.cores, info.threads);
    join([info.model.clone(), Some(layout)])
}

/// "WD_BLACK SN770 1TB · 931.5 GiB · NVMe SSD", without the parts that are unknown.
pub fn disk_info(info: &DiskInfo) -> SharedString {
    join([
        Some(info.model.as_ref().unwrap_or(&info.name).clone()),
        Some(bytes(info.size).into()),
        disk_kind(info).map(Into::into),
    ])
}

/// "NVMe SSD", or `None` if nothing is known.
pub fn disk_kind(info: &DiskInfo) -> Option<SharedString> {
    let connection = info.connection.map(DiskConnection::label);
    let kind = info.kind.map(|kind| match kind {
        DiskKind::Ssd => "SSD",
        DiskKind::HardDisk => "hard disk",
    });
    let kind: Vec<&str> = [connection, kind].into_iter().flatten().collect();
    (!kind.is_empty()).then(|| kind.join(" ").into())
}

/// "32 GB DDR4 · 3200 MT/s · CL16 · G.Skill · 2 of 2 slots", without the parts that are unknown or
/// that differ between modules. `None` if nothing is known.
pub fn memory_info(info: &MemoryInfo) -> Option<SharedString> {
    let kind = common(info, |module| module.kind.clone());
    let size = info.installed().map(|bytes| match &kind {
        Some(kind) => format!("{} {kind}", module_size(bytes)),
        None => module_size(bytes),
    });
    let used = info.modules.len();
    let text = join([
        size,
        common(info, |module| module.speed).map(|speed| format!("{speed} MT/s")),
        common(info, |module| module.timings).map(|timings| format!("CL{}", timings.cas)),
        common(info, |module| module.brand.clone()),
        info.slots
            .filter(|_| used > 0)
            .map(|slots| format!("{used} of {slots} slots")),
    ]);
    (!text.is_empty()).then_some(text)
}

/// The value that every module has, if they all have the same.
pub fn common<T: PartialEq>(
    info: &MemoryInfo,
    value: impl Fn(&MemoryModule) -> Option<T>,
) -> Option<T> {
    let mut values = info.modules.iter().map(value);
    let first = values.next()??;
    values
        .all(|value| value.as_ref() == Some(&first))
        .then_some(first)
}

/// "16 GB". Modules are sold in powers of two, under the decimal name.
pub fn module_size(bytes: u64) -> String {
    const GIB: u64 = 1 << 30;
    if bytes >= GIB {
        format!("{} GB", bytes / GIB)
    } else {
        format!("{} MB", bytes / (1 << 20))
    }
}

/// With a dot between the parts that are known.
pub fn join(parts: impl IntoIterator<Item = Option<String>>) -> SharedString {
    let parts: Vec<String> = parts.into_iter().flatten().collect();
    parts.join(" · ").into()
}

/// "14:32:10", with the date if it was not today.
pub fn moment(time: Timestamp) -> SharedString {
    let Ok(utc) = jiff::Timestamp::from_millisecond(time.0 as i64) else {
        return "–".into();
    };
    let local = utc.to_zoned_datetime(TimeZone::system());
    let today = local.date() == ZonedDateTime::now().date();
    let format = if today {
        "%H:%M:%S"
    } else {
        "%b %-d, %H:%M:%S"
    };
    local.strftime(format).to_string().into()
}

/// "14:30", or the date at midnight.
pub fn clock(time: Timestamp) -> SharedString {
    let Ok(utc) = jiff::Timestamp::from_millisecond(time.0 as i64) else {
        return "–".into();
    };
    let label = |format| {
        let local = utc.to_zoned_datetime(TimeZone::system());
        local.strftime(format).to_string()
    };
    let clock = label("%H:%M");
    if clock == "00:00" {
        label("%b %-d").into()
    } else {
        clock.into()
    }
}

/// "14:32", or "14:32:10" if the seconds matter.
pub fn time_of_day(time: Timestamp, with_seconds: bool) -> SharedString {
    local(time, if with_seconds { "%H:%M:%S" } else { "%H:%M" })
}

/// "14:00", "Dec 20" or "Dec", for a period that starts then.
pub fn period(start: Timestamp, span: TrafficSpan) -> SharedString {
    local(
        start,
        match span {
            TrafficSpan::Hours => "%H:%M",
            TrafficSpan::Days => "%b %-d",
            TrafficSpan::Months => "%b",
        },
    )
}

/// "Sun, Dec 20, 14:00", "Sun, Dec 20" or "December 2026"
pub fn full_period(start: Timestamp, span: TrafficSpan) -> SharedString {
    local(
        start,
        match span {
            TrafficSpan::Hours => "%a, %b %-d, %H:%M",
            TrafficSpan::Days => "%a, %b %-d",
            TrafficSpan::Months => "%B %Y",
        },
    )
}

/// "Dec 7, 2026"
pub fn date(time: Timestamp) -> SharedString {
    local(time, "%b %-d, %Y")
}

fn local(time: Timestamp, format: &str) -> SharedString {
    match jiff::Timestamp::from_millisecond(time.0 as i64) {
        Ok(utc) => {
            let local = utc.to_zoned_datetime(TimeZone::system());
            local.strftime(format).to_string().into()
        }
        Err(_) => "–".into(),
    }
}

/// `part / whole` from 0 to 1, and 0 when there is no whole (such as no swap).
pub fn fraction(part: u64, whole: u64) -> f32 {
    if whole == 0 {
        0.
    } else {
        (part as f64 / whole as f64) as f32
    }
}

#[cfg(test)]
mod tests {
    use monitor_core::{CoreClock, MemoryTimings};

    use super::*;

    #[test]
    fn picks_a_readable_unit() {
        assert_eq!(bytes(0), "0.0 KiB");
        assert_eq!(bytes(1536), "1.5 KiB");
        assert_eq!(bytes(1024 * 1024 - 1), "1.0 MiB");
        assert_eq!(bytes(28_602_504 * 1024), "27.3 GiB");
        assert_eq!(round_bytes(4096), "4 KiB");
        assert_eq!(round_bytes(1536), "1.5 KiB");
        assert_eq!(round_bytes(10 << 30), "10 GiB");
    }

    #[test]
    fn small_powers_have_a_decimal() {
        assert_eq!(watts(Some(0.25)), "0.2 W");
        assert_eq!(watts(Some(9.96)), "10 W");
        assert_eq!(watts(Some(142.4)), "142 W");
        assert_eq!(watts(None), "–");
    }

    #[test]
    fn only_a_separate_card_has_power_of_its_own() {
        let mut gpu = Gpu::default();
        gpu.readings.temperature_celsius = Some(40.);
        gpu.readings.power_watts = Some(28.);
        assert_eq!(gpu_sensors(&gpu), "40 °C · 28 W");
        gpu.info = monitor_core::GpuInfo {
            integrated: Some(true),
            ..Default::default()
        }
        .into();
        assert_eq!(gpu_sensors(&gpu), "40 °C");
    }

    #[test]
    fn does_not_repeat_the_unit() {
        const GIB: u64 = 1 << 30;
        assert_eq!(part_of(12 * GIB, 27 * GIB), "12.0 of 27.0 GiB");
        assert_eq!(part_of(GIB / 2, 27 * GIB), "512.0 MiB of 27.0 GiB");
    }

    #[test]
    fn describes_durations_and_speeds() {
        assert_eq!(duration(191_078), "2 d 5 h");
        assert_eq!(duration(3600 * 5 + 60 * 12), "5 h 12 min");
        assert_eq!(duration(59), "0 min");
        assert_eq!(link_speed(100), "100 Mbit/s");
        assert_eq!(link_speed(1000), "1 Gbit/s");
        assert_eq!(link_speed(2500), "2.5 Gbit/s");
    }

    #[test]
    fn describes_the_cpu_with_what_is_known() {
        let mut info = CpuInfo {
            model: Some("Chip".into()),
            cores: 8,
            threads: 16,
            ..Default::default()
        };
        let mut sensors = CpuSensors {
            // 3.7 GHz on average.
            clocks: vec![
                CoreClock { id: 0, mhz: 3000. },
                CoreClock { id: 1, mhz: 4400. },
            ],
            limit_mhz: Some(4673.8),
            temperature_celsius: Some(37.75),
            power_watts: Some(28.),
        };
        assert_eq!(cpu_info(&info), "Chip · 8 cores, 16 threads");
        assert_eq!(cpu_sensors(&sensors), "3.7 of 4.7 GHz · 38 °C · 28 W");
        info.model = None;
        assert_eq!(sensors.core_mhz(1), Some(4400.));
        sensors.clocks.clear();
        assert_eq!(cpu_info(&info), "8 cores, 16 threads");
        assert_eq!(cpu_sensors(&sensors), "38 °C · 28 W");
    }

    #[test]
    fn the_speed_of_the_memory_depends_on_its_kind() {
        let speed = |mhz, kind| vram_speed(mhz, Some(kind), None);
        assert_eq!(speed(1600., VramKind::Ddr4), "3200 MT/s");
        assert_eq!(speed(2000., VramKind::Gddr5), "8000 MT/s");
        assert_eq!(speed(1000., VramKind::Gddr6), "16000 MT/s");
        assert_eq!(speed(1600., VramKind::Lpddr5), "1600 MHz");
        assert_eq!(vram_speed(1600., None, Some(true)), "3200 MT/s");
        assert_eq!(vram_speed(1600., None, Some(false)), "1600 MHz");
    }

    #[test]
    fn describes_a_pcie_link() {
        let link = |speed| pcie(PcieLink { speed, lanes: 16 });
        assert_eq!(link(16.), "4.0 ×16");
        assert_eq!(link(20.), "20 GT/s ×16");
    }

    #[test]
    fn describes_a_disk_with_what_is_known() {
        let mut info = DiskInfo {
            name: "sda".into(),
            size: 1 << 40,
            ..Default::default()
        };
        assert_eq!(disk_info(&info), "sda · 1.0 TiB");
        info.model = Some("Disk".into());
        info.connection = Some(DiskConnection::Sata);
        assert_eq!(disk_info(&info), "Disk · 1.0 TiB · SATA");
        info.kind = Some(DiskKind::HardDisk);
        assert_eq!(disk_info(&info), "Disk · 1.0 TiB · SATA hard disk");
    }

    #[test]
    fn describes_the_memory_with_what_is_known() {
        let module = MemoryModule {
            size: 16 << 30,
            kind: Some("DDR4".into()),
            speed: Some(3200),
            brand: Some("G.Skill".into()),
            part: None,
            timings: Some(MemoryTimings {
                cas: 16,
                row_to_column: 18,
                precharge: 18,
                active: 38,
            }),
            ..Default::default()
        };
        let mut info = MemoryInfo {
            slots: Some(4),
            modules: vec![module.clone(), module],
            ..Default::default()
        };
        assert_eq!(
            memory_info(&info).unwrap(),
            "32 GB DDR4 · 3200 MT/s · CL16 · G.Skill · 2 of 4 slots"
        );
        info.slots = None;
        info.modules[1].brand = Some("Other".into());
        info.modules[1].timings = None;
        assert_eq!(memory_info(&info).unwrap(), "32 GB DDR4 · 3200 MT/s");
        assert_eq!(memory_info(&MemoryInfo::default()), None);
    }

    #[test]
    fn formats_percentages_and_fractions() {
        assert_eq!(percent(Some(12.34), 1), "12.3%");
        assert_eq!(percent(None, 1), "–");
        assert_eq!(fraction(1, 4), 0.25);
        assert_eq!(fraction(0, 0), 0.);
    }
}
