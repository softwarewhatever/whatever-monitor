//! Finds the graphics cards, and reads what they have in common.

use std::{
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};

use monitor_core::{FailureCause, FailureLog, Gpu, GpuInfo, GpuReadings};

use super::{
    amd::AmdGpu,
    engines::{EngineLoads, Loads},
    names,
};
use crate::{company, pci_ids, pcie::LinkFiles, sysfs::Attribute};

const PCI_DEVICES: &str = "/sys/bus/pci/devices";

/// How to read the cards of one brand, or of one of its drivers.
pub(super) trait Adapter: Send {
    fn integrated(&self) -> Option<bool>;

    /// Only called while the card is awake. `loads` is `None` until they are measured.
    fn read(&self, loads: Option<&EngineLoads>, failures: &mut FailureLog) -> GpuReadings;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Brand {
    Amd,
    Nvidia,
    Intel,
    Other,
}

impl Brand {
    fn from_vendor(id: u32) -> Self {
        match id {
            0x1002 => Self::Amd,
            0x10de => Self::Nvidia,
            0x8086 => Self::Intel,
            _ => Self::Other,
        }
    }

    pub(super) fn label(self) -> Option<&'static str> {
        match self {
            Self::Amd => Some("AMD"),
            Self::Nvidia => Some("NVIDIA"),
            Self::Intel => Some("Intel"),
            Self::Other => None,
        }
    }

    /// `None` if this driver is not supported yet. The card is then listed without readings.
    fn adapter(self, driver: Option<&str>, device: &Path) -> Option<Box<dyn Adapter>> {
        match (self, driver?) {
            (Self::Amd, "amdgpu") => Some(Box::new(AmdGpu::open(device))),
            _ => None,
        }
    }

    /// The device whose PCIe link is the one that goes to the slot.
    fn link_end(self, device: &Path) -> PathBuf {
        match self {
            Self::Amd => super::amd::link_end(device),
            _ => device.to_owned(),
        }
    }
}

pub(super) struct Card {
    info: Arc<GpuInfo>,
    power: Attribute,
    link: LinkFiles,
    adapter: Option<Box<dyn Adapter>>,
}

/// In the order of their addresses, which stays the same between boots.
pub(super) fn discover(failures: &mut FailureLog) -> Vec<Card> {
    let entries = fs::read_dir(PCI_DEVICES).map_err(FailureCause::from);
    let mut devices: Vec<PathBuf> = failures
        .load("Graphics cards", PCI_DEVICES, entries)
        .into_iter()
        .flatten()
        // The entries are links. The real path also has the bridges that lead to each device.
        .filter_map(|entry| fs::canonicalize(entry.ok()?.path()).ok())
        .filter(|device| is_graphics_card(device))
        .collect();
    devices.sort_by(|a, b| a.file_name().cmp(&b.file_name()));
    let pci_table = pci_ids::read_table();
    devices
        .iter()
        .filter_map(|device| {
            let card = Card::open(device, pci_table.as_deref(), failures);
            if card.is_none() {
                let device = device.display().to_string();
                failures.add("Graphics card", device, FailureCause::Malformed);
            }
            card
        })
        .collect()
}

fn is_graphics_card(device: &Path) -> bool {
    /// The upper byte of the class, whatever the kind of display controller.
    const DISPLAY: u32 = 0x03;
    read_hex(device, "class").is_some_and(|class| class >> 16 == DISPLAY)
}

impl Card {
    fn open(device: &Path, pci_table: Option<&str>, failures: &mut FailureLog) -> Option<Self> {
        let address = device.file_name()?.to_str()?.to_owned();
        let vendor = read_hex(device, "vendor")?;
        let device_id = read_hex(device, "device")?;
        let revision = read_hex(device, "revision");
        let subsystem_vendor_id = read_hex(device, "subsystem_vendor");
        let subsystem_device_id = read_hex(device, "subsystem_device");
        let brand = Brand::from_vendor(vendor);
        let driver = fs::read_link(device.join("driver")).ok();
        let driver = driver.as_deref().and_then(Path::file_name);
        let driver = driver.and_then(|name| name.to_str()).map(str::to_owned);
        let adapter = brand.adapter(driver.as_deref(), device);
        if adapter.is_none() {
            let (source, cause) = match driver.as_deref() {
                Some(driver) => (format!("driver {driver}"), FailureCause::Unsupported),
                None => (
                    device.join("driver").display().to_string(),
                    FailureCause::Missing,
                ),
            };
            failures.add(format!("Readings of the card at {address}"), source, cause);
        }
        let name = names::find(
            brand,
            vendor,
            device_id,
            revision.unwrap_or(0),
            pci_table,
            failures,
        );
        let brand_name = brand.label().map(str::to_owned).or_else(|| {
            pci_ids::find_vendor(pci_table?, vendor).map(|vendor| company::short_name(&vendor))
        });
        let subsystem_vendor = subsystem_vendor_id
            .and_then(|id| pci_ids::find_vendor(pci_table?, id))
            .map(|vendor| company::short_name(&vendor));
        let vbios = fs::read_to_string(device.join("vbios_version"))
            .ok()
            .map(|text| text.trim().to_owned())
            .filter(|text| !text.is_empty());
        let boot_vga = fs::read_to_string(device.join("boot_vga"))
            .ok()
            .and_then(|text| match text.trim() {
                "1" => Some(true),
                "0" => Some(false),
                _ => None,
            });
        Some(Self {
            info: Arc::new(GpuInfo {
                name,
                address,
                integrated: adapter.as_ref().and_then(|adapter| adapter.integrated()),
                brand: brand_name,
                driver,
                vendor_id: Some(vendor),
                device_id: Some(device_id),
                subsystem_vendor_id,
                subsystem_device_id,
                subsystem_vendor,
                revision,
                vbios,
                boot_vga,
            }),
            power: Attribute::open(device.join("power/runtime_status")),
            link: LinkFiles::open(&brand.link_end(device)),
            adapter,
        })
    }

    pub(super) fn has_adapter(&self) -> bool {
        self.adapter.is_some()
    }

    pub(super) fn read(&self, loads: Option<&Loads>, failures: &mut FailureLog) -> Gpu {
        let gpu = Gpu {
            info: self.info.clone(),
            ..Default::default()
        };
        // Laptops power their second card down. Reading almost anything else would wake it up.
        if self.is_asleep() {
            return Gpu {
                asleep: true,
                ..gpu
            };
        }
        let loads = loads.map(|loads| loads.of(&self.info.address));
        Gpu {
            pcie: self.link.load("PCIe link", failures),
            readings: match &self.adapter {
                Some(adapter) => adapter.read(loads, failures),
                None => GpuReadings::default(),
            },
            ..gpu
        }
    }

    fn is_asleep(&self) -> bool {
        // Kernels that cannot power it down do not have this file.
        let status = self.power.text();
        matches!(status.as_deref(), Ok("suspended" | "suspending"))
    }
}

pub(super) fn read_hex(device: &Path, name: &str) -> Option<u32> {
    let text = fs::read_to_string(device.join(name)).ok()?;
    u32::from_str_radix(text.trim().strip_prefix("0x")?, 16).ok()
}

#[cfg(test)]
mod tests {
    use monitor_core::{Failure, PcieLink, PcieLinks};

    use super::*;
    use crate::sysfs::testing::{set_driver, write};

    const NVIDIA: [(&str, &str); 7] = [
        ("class", "0x030200"),
        ("vendor", "0x10de"),
        ("device", "0xffff"),
        ("current_link_speed", "2.5 GT/s PCIe"),
        ("current_link_width", "8"),
        ("max_link_speed", "16.0 GT/s PCIe"),
        ("max_link_width", "16"),
    ];

    #[test]
    fn a_card_without_an_adapter_is_still_listed() {
        let folder = tempfile::tempdir().unwrap();
        let device = folder.path().join("0000:01:00.0");
        write(&device, &NVIDIA);
        set_driver(&device, "nvidia");
        assert!(is_graphics_card(&device));

        let mut failures = FailureLog::default();
        let card = Card::open(&device, None, &mut failures).unwrap();
        assert!(!card.has_adapter());
        let expected = Failure {
            what: "Readings of the card at 0000:01:00.0".into(),
            source: "driver nvidia".into(),
            cause: FailureCause::Unsupported,
        };
        assert_eq!(failures.failures()[0], expected);
        let gpu = card.read(None, &mut failures);
        assert_eq!(gpu.info.name, "NVIDIA graphics (ffff)");
        assert_eq!(gpu.info.address, "0000:01:00.0");
        assert_eq!(gpu.info.brand.as_deref(), Some("NVIDIA"));
        assert_eq!(gpu.info.driver.as_deref(), Some("nvidia"));
        assert_eq!(gpu.info.vendor_id, Some(0x10de));
        assert_eq!(gpu.info.device_id, Some(0xffff));
        assert_eq!(gpu.readings, GpuReadings::default());
        let expected = PcieLinks {
            current: PcieLink {
                speed: 2.5,
                lanes: 8,
            },
            max: PcieLink {
                speed: 16.,
                lanes: 16,
            },
        };
        assert_eq!(gpu.pcie, Some(expected));
    }

    #[test]
    fn a_card_asleep_is_left_alone() {
        let folder = tempfile::tempdir().unwrap();
        let device = folder.path().join("0000:01:00.0");
        write(&device, &NVIDIA);
        write(&device, &[("power/runtime_status", "suspended")]);
        let mut failures = FailureLog::default();
        let card = Card::open(&device, None, &mut failures).unwrap();
        failures.clear();
        let gpu = card.read(None, &mut failures);
        assert_eq!(failures.failures(), [], "it is not a failure to be asleep");
        assert!(gpu.asleep);
        assert_eq!(gpu.pcie, None);

        write(&device, &[("power/runtime_status", "active")]);
        let gpu = card.read(None, &mut failures);
        assert!(!gpu.asleep);
        assert!(gpu.pcie.is_some());
    }

    #[test]
    fn other_devices_are_not_graphics_cards() {
        let folder = tempfile::tempdir().unwrap();
        write(folder.path(), &[("class", "0x040300")]);
        assert!(!is_graphics_card(folder.path()));
    }
}
