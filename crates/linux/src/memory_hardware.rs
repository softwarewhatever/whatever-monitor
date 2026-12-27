//! What the RAM is, from two sources that need no root.
//!
//! The firmware describes every slot, and udev keeps a readable copy of that. It does not know the
//! timings and often not the brand, which are in a chip on each module.

use std::{collections::HashMap, fs};

use monitor_core::{FailureCause, FailureLog, MemoryInfo, MemoryModule, MemorySlot, MemoryTimings};

use crate::sysfs;

const FIRMWARE: &str = "/run/udev/data/+dmi:id";
const I2C_DEVICES: &str = "/sys/bus/i2c/devices";
/// The kernel's name for the chip on DDR4 modules. The one of DDR5 is laid out differently.
const DDR4_CHIP: &str = "ee1004";

pub(crate) fn discover(failures: &mut FailureLog) -> MemoryInfo {
    match failures.load("Modules", FIRMWARE, sysfs::read(FIRMWARE)) {
        Some(firmware) => describe(&firmware, &read_chips(failures), failures),
        None => MemoryInfo::default(),
    }
}

fn read_chips(failures: &mut FailureLog) -> Vec<Vec<u8>> {
    // Without any, each module says that its timings are missing.
    fs::read_dir(I2C_DEVICES)
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            let device = entry.ok()?.path();
            let name = fs::read_to_string(device.join("name")).ok()?;
            if name.trim() != DDR4_CHIP {
                return None;
            }
            let path = device.join("eeprom");
            let chip = match fs::read(&path) {
                Ok(bytes) if Ddr4Chip::new(&bytes).is_none() => Err(FailureCause::Malformed),
                result => result.map_err(FailureCause::from),
            };
            failures.load("Chip of a module", path.display().to_string(), chip)
        })
        .collect()
}

/// What the firmware says about one slot.
#[derive(Clone, Copy)]
struct Slot<'a> {
    values: &'a HashMap<&'a str, &'a str>,
    index: u32,
}

impl<'a> Slot<'a> {
    fn value(self, key: &str) -> Result<&'a str, FailureCause> {
        let key = format!("MEMORY_DEVICE_{}_{key}", self.index);
        let value = self.values.get(key.as_str());
        value
            .and_then(|value| known(value))
            .ok_or(FailureCause::Missing)
    }

    fn number(self, key: &str) -> Result<u64, FailureCause> {
        match self.value(key)?.parse() {
            Ok(0) => Err(FailureCause::Missing),
            number => number.map_err(|_| FailureCause::Malformed),
        }
    }

    /// Keeps the error of reading `key`, if any, in `failures`.
    fn load<T>(
        self,
        what: &str,
        key: &str,
        result: Result<T, FailureCause>,
        failures: &mut FailureLog,
    ) -> Option<T> {
        result
            .map_err(|cause| {
                let source = format!("{FIRMWARE}: MEMORY_DEVICE_{}_{key}", self.index);
                failures.add(self.describe(what), source, cause);
            })
            .ok()
    }

    fn describe(self, what: &str) -> String {
        format!("{what} of the module in slot {}", self.index + 1)
    }
}

fn describe(firmware: &str, chips: &[Vec<u8>], failures: &mut FailureLog) -> MemoryInfo {
    const SLOTS: &str = "MEMORY_ARRAY_NUM_DEVICES";
    const MAX_CAPACITY: &str = "MEMORY_ARRAY_MAX_CAPACITY";
    let values: HashMap<&str, &str> = firmware
        .lines()
        .filter_map(|line| line.strip_prefix("E:")?.split_once('='))
        .collect();
    let slots = match values.get(SLOTS) {
        Some(count) => count.parse().map_err(|_| FailureCause::Malformed),
        None => Err(FailureCause::Missing),
    };
    let slots = failures.load("Modules", format!("{FIRMWARE}: {SLOTS}"), slots);
    let max_capacity = values
        .get(MAX_CAPACITY)
        .and_then(|value| value.trim().parse::<u64>().ok())
        .filter(|value| *value > 0);
    let mut modules = Vec::new();
    let mut slot_details = Vec::new();
    // More than any board has, in case the count is corrupt.
    for index in 0..slots.unwrap_or(0).min(256) {
        let slot = Slot {
            values: &values,
            index,
        };
        let locator = slot.value("LOCATOR").ok().map(str::to_owned);
        let bank_locator = slot.value("BANK_LOCATOR").ok().map(str::to_owned);
        let form_factor = slot.value("FORM_FACTOR").ok().map(str::to_owned);
        let size = match slot.number("SIZE") {
            // The slot is empty.
            Err(FailureCause::Missing) => {
                slot_details.push(MemorySlot {
                    index,
                    locator,
                    bank_locator,
                    form_factor,
                    module: None,
                });
                continue;
            }
            size => {
                let Some(size) = slot.load("Size", "SIZE", size, failures) else {
                    slot_details.push(MemorySlot {
                        index,
                        locator,
                        bank_locator,
                        form_factor,
                        module: None,
                    });
                    continue;
                };
                size
            }
        };
        let speed = slot
            .number("CONFIGURED_SPEED_MTS")
            .or_else(|_| slot.number("SPEED_MTS"))
            .and_then(|speed| speed.try_into().map_err(|_| FailureCause::Malformed));
        let speed = slot.load("Speed", "CONFIGURED_SPEED_MTS", speed, failures);
        let max_speed = slot
            .number("SPEED_MTS")
            .ok()
            .and_then(|speed| speed.try_into().ok());
        let part = slot.value("PART_NUMBER");
        let part = slot.load("Part number", "PART_NUMBER", part, failures);
        // The two sources number the modules differently, but equal parts have equal chips.
        let chip = chips
            .iter()
            .filter_map(|bytes| Ddr4Chip::new(bytes))
            .find(|chip| part.is_some() && chip.part() == part);
        if chip.is_none() {
            let what = slot.describe("Rated timings");
            failures.add(what, I2C_DEVICES, FailureCause::Missing);
        }
        let kind = slot.load("Type", "TYPE", slot.value("TYPE"), failures);
        let brand = match chip.and_then(|chip| chip.brand()) {
            Some(brand) => Ok(brand),
            None => slot.value("MANUFACTURER"),
        };
        let brand = slot.load("Brand", "MANUFACTURER", brand, failures);
        let serial = slot
            .value("SERIAL_NUMBER")
            .ok()
            .filter(|serial| !is_placeholder_serial(serial))
            .map(str::to_owned);
        let type_detail = slot.value("TYPE_DETAIL").ok().map(str::to_owned);
        let rank = slot
            .number("RANK")
            .ok()
            .and_then(|rank| rank.try_into().ok());
        let data_width = slot
            .number("DATA_WIDTH")
            .ok()
            .and_then(|width| width.try_into().ok());
        let total_width = slot
            .number("TOTAL_WIDTH")
            .ok()
            .and_then(|width| width.try_into().ok());
        let voltage_mv = chip
            .zip(speed)
            .and_then(|(chip, speed)| chip.voltage_mv(speed));
        let module = MemoryModule {
            size,
            kind: kind.map(str::to_owned),
            speed,
            max_speed,
            brand: brand.map(str::to_owned),
            part: part.map(str::to_owned),
            serial,
            form_factor: form_factor.clone(),
            type_detail,
            rank,
            data_width,
            total_width,
            voltage_mv,
            // Having none for this speed is not a failure: someone chose them by hand.
            timings: chip
                .zip(speed)
                .and_then(|(chip, speed)| chip.timings(speed)),
        };
        modules.push(module.clone());
        slot_details.push(MemorySlot {
            index,
            locator,
            bank_locator,
            form_factor,
            module: Some(module),
        });
    }
    MemoryInfo {
        slots,
        max_capacity,
        modules,
        slot_details,
    }
}

fn is_placeholder_serial(serial: &str) -> bool {
    let trimmed = serial.trim();
    trimmed.is_empty()
        || trimmed.chars().all(|c| c == '0')
        || trimmed.chars().all(|c| c == 'F' || c == 'f')
}

/// Leaves out what firmware writes when it has nothing to say.
fn known(value: &str) -> Option<&str> {
    let value = value.trim();
    let placeholder = ["", "unknown", "not specified", "undefined", "none"]
        .iter()
        .any(|placeholder| value.eq_ignore_ascii_case(placeholder));
    (!placeholder).then_some(value)
}

/// The contents of the chip on a DDR4 module, laid out by JEDEC, with Intel's XMP profiles in the
/// part left to manufacturers.
#[derive(Clone, Copy)]
struct Ddr4Chip<'a>(&'a [u8; 512]);

impl<'a> Ddr4Chip<'a> {
    const DDR4: u8 = 0x0c;
    const XMP: usize = 0x180;
    const XMP_MAGIC: [u8; 2] = [0x0c, 0x4a];
    const XMP_PROFILES: [usize; 2] = [0x189, 0x1b8];

    fn new(bytes: &'a [u8]) -> Option<Self> {
        let bytes: &[u8; 512] = bytes.try_into().ok()?;
        (bytes[2] == Self::DDR4).then_some(Self(bytes))
    }

    fn part(self) -> Option<&'a str> {
        let text = str::from_utf8(&self.0[329..349]).ok()?;
        known(text.trim_end_matches('\0'))
    }

    fn brand(self) -> Option<&'static str> {
        // The top bit is parity.
        let id = (self.0[320] & 0x7f, self.0[321]);
        Some(match id {
            (0x00, 0x2c) => "Micron",
            (0x00, 0xad) => "SK Hynix",
            (0x00, 0xce) => "Samsung",
            (0x01, 0x4f) => "Transcend",
            (0x01, 0x7a) => "Apacer",
            (0x01, 0x98) => "Kingston",
            (0x01, 0xba) => "PNY",
            (0x02, 0x9e) => "Corsair",
            (0x03, 0x0b) => "Nanya",
            (0x04, 0x43) => "Ramaxel",
            (0x04, 0xcb) => "ADATA",
            (0x04, 0xcd) => "G.Skill",
            (0x04, 0xef) => "Team Group",
            (0x05, 0x02) => "Patriot",
            (0x05, 0x9b) => "Crucial",
            _ => return None,
        })
    }

    /// The timings the module is rated for at `speed`, in MT/s. `None` if it is not rated for it,
    /// which means that someone chose the timings by hand.
    fn timings(self, speed: u32) -> Option<MemoryTimings> {
        let profile = self
            .xmp_profiles()
            .find(|(_, profile)| profile.speed().abs_diff(speed) <= speed / 100);
        let standard = self.standard();
        match profile {
            Some((_, profile)) => profile.timings(),
            None if speed <= standard.speed() + speed / 100 => Delays {
                clock: 2_000_000 / speed.max(1),
                ..standard
            }
            .timings(),
            None => None,
        }
    }

    /// Module voltage in millivolts for `speed` (from matching XMP profile or JEDEC standard VDD).
    fn voltage_mv(self, speed: u32) -> Option<u32> {
        let profile = self
            .xmp_profiles()
            .find(|(_, profile)| profile.speed().abs_diff(speed) <= speed / 100);
        if let Some((start, _)) = profile {
            let vdd = self.0[start];
            return Some(u32::from(vdd >> 7) * 1000 + u32::from(vdd & 0x7f) * 10);
        }
        (self.0[11] & 0x01 != 0).then_some(1200)
    }

    fn standard(self) -> Delays {
        let bytes = self.0;
        Delays {
            clock: picoseconds(bytes[18], bytes[125]),
            cas: picoseconds(bytes[24], bytes[123]),
            row_to_column: picoseconds(bytes[25], bytes[122]),
            precharge: picoseconds(bytes[26], bytes[121]),
            active: wide_picoseconds(bytes[27], bytes[28]),
        }
    }

    fn xmp_profiles(self) -> impl Iterator<Item = (usize, Delays)> {
        let present = self.0[Self::XMP..].starts_with(&Self::XMP_MAGIC);
        let enabled = self.0[Self::XMP + 2];
        Self::XMP_PROFILES
            .into_iter()
            .enumerate()
            .filter(move |(index, _)| present && enabled & (1 << index) != 0)
            .map(move |(_, start)| {
                let bytes = &self.0[start..];
                (
                    start,
                    Delays {
                        clock: picoseconds(bytes[3], bytes[38]),
                        cas: picoseconds(bytes[8], bytes[37]),
                        row_to_column: picoseconds(bytes[9], bytes[36]),
                        precharge: picoseconds(bytes[10], bytes[35]),
                        active: wide_picoseconds(bytes[11], bytes[12]),
                    },
                )
            })
    }
}

/// Times are stored in steps of 125 ps, with a signed correction in picoseconds.
fn picoseconds(steps: u8, correction: u8) -> u32 {
    (u32::from(steps) * 125).saturating_add_signed(correction.cast_signed().into())
}

/// The upper bits share their byte with those of another time.
fn wide_picoseconds(upper: u8, lower: u8) -> u32 {
    (u32::from(upper & 0x0f) << 8 | u32::from(lower)) * 125
}

/// In picoseconds.
#[derive(Debug, Clone, Copy)]
struct Delays {
    clock: u32,
    cas: u32,
    row_to_column: u32,
    precharge: u32,
    active: u32,
}

impl Delays {
    /// In MT/s. Two transfers per clock.
    fn speed(self) -> u32 {
        2_000_000_u32.checked_div(self.clock).unwrap_or(0)
    }

    fn timings(self) -> Option<MemoryTimings> {
        // JEDEC's rounding: up, unless only a rounded clock put it over a whole number.
        let clocks = |time: u32| Some(((time * 1000).checked_div(self.clock)? + 974) / 1000);
        Some(MemoryTimings {
            cas: clocks(self.cas)?,
            row_to_column: clocks(self.row_to_column)?,
            precharge: clocks(self.precharge)?,
            active: clocks(self.active)?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIRMWARE: &str = "\
I:12345
E:ID_VENDOR=Board
E:MEMORY_ARRAY_MAX_CAPACITY=137438953472
E:MEMORY_ARRAY_NUM_DEVICES=3
E:MEMORY_DEVICE_0_SIZE=17179869184
E:MEMORY_DEVICE_0_FORM_FACTOR=DIMM
E:MEMORY_DEVICE_0_LOCATOR=DIMM 0
E:MEMORY_DEVICE_0_BANK_LOCATOR=P0 CHANNEL A
E:MEMORY_DEVICE_0_TYPE=DDR4
E:MEMORY_DEVICE_0_TYPE_DETAIL=Synchronous Unbuffered (Unregistered)
E:MEMORY_DEVICE_0_SPEED_MTS=3600
E:MEMORY_DEVICE_0_CONFIGURED_SPEED_MTS=3200
E:MEMORY_DEVICE_0_MANUFACTURER=Unknown
E:MEMORY_DEVICE_0_SERIAL_NUMBER=00000000
E:MEMORY_DEVICE_0_PART_NUMBER=F4-3200C16-16GIS
E:MEMORY_DEVICE_0_RANK=2
E:MEMORY_DEVICE_0_DATA_WIDTH=64
E:MEMORY_DEVICE_0_TOTAL_WIDTH=64
E:MEMORY_DEVICE_1_PRESENT=0
E:MEMORY_DEVICE_1_FORM_FACTOR=DIMM
E:MEMORY_DEVICE_1_LOCATOR=DIMM 1
E:MEMORY_DEVICE_1_BANK_LOCATOR=P0 CHANNEL A
E:MEMORY_DEVICE_1_TYPE=Unknown
E:MEMORY_DEVICE_2_SIZE=8589934592
E:MEMORY_DEVICE_2_FORM_FACTOR=DIMM
E:MEMORY_DEVICE_2_LOCATOR=DIMM 0
E:MEMORY_DEVICE_2_BANK_LOCATOR=P0 CHANNEL B
E:MEMORY_DEVICE_2_TYPE=DDR4
E:MEMORY_DEVICE_2_SPEED_MTS=2666
E:MEMORY_DEVICE_2_MANUFACTURER=Acme
E:MEMORY_DEVICE_2_SERIAL_NUMBER=ABC12345
E:MEMORY_DEVICE_2_PART_NUMBER=Other   
";

    /// The relevant bytes of a real G.Skill module.
    fn chip() -> Vec<u8> {
        let mut bytes = vec![0; 512];
        bytes[2] = 0x0c;
        bytes[18] = 8;
        bytes[125] = (-62_i8).cast_unsigned();
        bytes[24..29].copy_from_slice(&[110, 110, 110, 0x11, 8]);
        bytes[320..322].copy_from_slice(&[0x04, 0xcd]);
        bytes[329..345].copy_from_slice(b"F4-3200C16-16GIS");
        bytes[0x180..0x183].copy_from_slice(&[0x0c, 0x4a, 0x05]);
        bytes[0x189..0x196]
            .copy_from_slice(&[0xa3, 0, 0, 5, 0, 2, 0, 0, 0x50, 0x5a, 0x5a, 0x10, 0xbe]);
        bytes
    }

    fn timings(cas: u32, row_to_column: u32, precharge: u32, active: u32) -> MemoryTimings {
        MemoryTimings {
            cas,
            row_to_column,
            precharge,
            active,
        }
    }

    #[test]
    fn combines_the_firmware_with_the_chips() {
        let mut failures = FailureLog::default();
        let info = describe(FIRMWARE, &[vec![0; 512], chip()], &mut failures);
        assert_eq!(info.slots, Some(3));
        assert_eq!(info.max_capacity, Some(128 << 30));
        assert_eq!(info.installed(), Some(24 << 30));
        assert_eq!(
            info.modules,
            [
                MemoryModule {
                    size: 16 << 30,
                    kind: Some("DDR4".into()),
                    speed: Some(3200),
                    max_speed: Some(3600),
                    brand: Some("G.Skill".into()),
                    part: Some("F4-3200C16-16GIS".into()),
                    serial: None,
                    form_factor: Some("DIMM".into()),
                    type_detail: Some("Synchronous Unbuffered (Unregistered)".into()),
                    rank: Some(2),
                    data_width: Some(64),
                    total_width: Some(64),
                    voltage_mv: Some(1350),
                    timings: Some(timings(16, 18, 18, 38)),
                },
                MemoryModule {
                    size: 8 << 30,
                    kind: Some("DDR4".into()),
                    speed: Some(2666),
                    max_speed: Some(2666),
                    brand: Some("Acme".into()),
                    part: Some("Other".into()),
                    serial: Some("ABC12345".into()),
                    form_factor: Some("DIMM".into()),
                    type_detail: None,
                    rank: None,
                    data_width: None,
                    total_width: None,
                    voltage_mv: None,
                    timings: None,
                },
            ]
        );
        assert_eq!(info.slot_details.len(), 3);
        assert_eq!(info.slot_details[0].locator.as_deref(), Some("DIMM 0"));
        assert_eq!(
            info.slot_details[0].bank_locator.as_deref(),
            Some("P0 CHANNEL A")
        );
        assert!(info.slot_details[0].module.is_some());
        assert_eq!(info.slot_details[1].locator.as_deref(), Some("DIMM 1"));
        assert!(info.slot_details[1].module.is_none());
        assert_eq!(
            info.slot_details[2].bank_locator.as_deref(),
            Some("P0 CHANNEL B")
        );
        assert!(info.slot_details[2].module.is_some());
        let failures = failures.failures();
        assert_eq!(failures.len(), 1);
        assert_eq!(failures[0].what, "Rated timings of the module in slot 3");
    }

    #[test]
    fn says_what_the_firmware_lacks() {
        let firmware = "E:MEMORY_ARRAY_NUM_DEVICES=2\nE:MEMORY_DEVICE_0_SIZE=1024\n\
                        E:MEMORY_DEVICE_0_TYPE=DDR5\nE:MEMORY_DEVICE_0_SPEED_MTS=fast\n\
                        E:MEMORY_DEVICE_0_MANUFACTURER=Unknown\n";
        let mut failures = FailureLog::default();
        let info = describe(firmware, &[], &mut failures);
        assert_eq!(info.modules.len(), 1);
        let found: Vec<_> = failures
            .failures()
            .iter()
            .map(|failure| (&*failure.what, &failure.cause))
            .collect();
        let expected = [
            ("Speed of the module in slot 1", &FailureCause::Malformed),
            (
                "Part number of the module in slot 1",
                &FailureCause::Missing,
            ),
            (
                "Rated timings of the module in slot 1",
                &FailureCause::Missing,
            ),
            ("Brand of the module in slot 1", &FailureCause::Missing),
        ];
        assert_eq!(found, expected, "the empty slot is fine");
    }

    #[test]
    fn knows_nothing_without_sources() {
        let info = describe("", &[], &mut FailureLog::default());
        assert_eq!(info, MemoryInfo::default());
        assert_eq!(info.installed(), None);
    }

    #[test]
    fn timings_depend_on_the_speed() {
        let bytes = chip();
        let chip = Ddr4Chip::new(&bytes).unwrap();
        assert_eq!(chip.timings(3200), Some(timings(16, 18, 18, 38)));
        assert_eq!(chip.timings(2133).unwrap().cas, 15);
        assert_eq!(chip.timings(3600), None, "overclocked by hand");
    }

    #[test]
    fn rejects_chips_of_other_kinds() {
        assert!(Ddr4Chip::new(&[0; 512]).is_none());
        assert!(Ddr4Chip::new(&chip()[..256]).is_none());
    }
}
