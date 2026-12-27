//! What does not change until the machine restarts.

use std::{env, fs, path::Path};

use monitor_core::{Chassis, FailureCause, FailureLog, FirmwareInfo, SystemInfo};

use crate::{company, disk::drives::text, pci_ids};

/// What the firmware says about the machine. ARM boards mostly do not have it.
const DMI: &str = "sys/class/dmi/id";
const EFI: &str = "sys/firmware/efi";
const SECURE_BOOT: &str = "efivars/SecureBoot-8be4df61-93ca-11d2-aa0d-00e098032b8c";

/// `root` is "/", except in tests.
pub(super) fn read(root: &Path, failures: &mut FailureLog) -> SystemInfo {
    let kernel = root.join("proc/sys/kernel");
    let mut fact = |what: &'static str, file: &str| {
        let source = kernel.join(file).display().to_string();
        failures.load(what, source, text(&kernel, file))
    };
    let host_name = fact("Name of the computer", "hostname");
    let release = fact("Kernel version", "osrelease");
    let architecture = fact("Architecture", "arch");
    let mut variable = |what: &'static str, name: &'static str| {
        let value = env::var(name).ok().filter(|value| !value.is_empty());
        failures.load(what, name, value.ok_or(FailureCause::Missing))
    };
    let desktop = variable("Desktop", "XDG_CURRENT_DESKTOP");
    let session = variable("Type of session", "XDG_SESSION_TYPE");
    let machine = Machine::read(root, failures);
    let pci_table = pci_ids::read_table();
    let (chipset, pci_devices_count) = read_pci_summary(root, pci_table.as_deref());
    let opt_dmi = |file: &str| dmi(root, file).ok();
    let board_vendor = opt_dmi("board_vendor").map(|name| company::short_name(&name));
    let board_model = opt_dmi("board_name");
    let board_version = opt_dmi("board_version");
    let sys_vendor = opt_dmi("sys_vendor").map(|name| company::short_name(&name));
    let product_name = opt_dmi("product_name");
    let product_version = opt_dmi("product_version");
    let product_family = opt_dmi("product_family");
    let chassis_vendor = opt_dmi("chassis_vendor").map(|name| company::short_name(&name));
    let chassis_version = opt_dmi("chassis_version");
    SystemInfo {
        host_name,
        os: read_os(root, failures),
        kernel: release,
        architecture,
        // Such as "ubuntu:GNOME", with the most general one last.
        desktop: desktop.and_then(|names| Some(names.rsplit(':').next()?.to_owned())),
        session: session.map(|session| match &*session {
            "wayland" => "Wayland".to_owned(),
            "x11" => "X11".to_owned(),
            _ => session,
        }),
        chassis: machine.chassis,
        model: machine.model,
        board: machine.board,
        board_vendor,
        board_model,
        board_version,
        sys_vendor,
        product_name,
        product_version,
        product_family,
        chassis_vendor,
        chassis_version,
        chipset,
        pci_devices_count,
        firmware: read_firmware(root, failures),
    }
}

fn read_os(root: &Path, failures: &mut FailureLog) -> Option<String> {
    const FILES: [&str; 2] = ["etc/os-release", "usr/lib/os-release"];
    let text = fs::read_to_string(root.join(FILES[0]))
        .or_else(|_| fs::read_to_string(root.join(FILES[1])))
        .map_err(FailureCause::from);
    let name = text.and_then(|text| {
        let name = text
            .lines()
            .find_map(|line| line.strip_prefix("PRETTY_NAME="));
        let name = name.map(|name| name.trim_matches(['"', '\'']).to_owned());
        name.ok_or(FailureCause::Missing)
    });
    failures.load("Operating system", "/etc/os-release", name)
}

/// Leaves out what manufacturers forget to fill in.
fn dmi(root: &Path, file: &str) -> Result<String, FailureCause> {
    const PLACEHOLDERS: [&str; 7] = [
        "to be filled by o.e.m.",
        "default string",
        "system product name",
        "system manufacturer",
        "not applicable",
        "not specified",
        "o.e.m.",
    ];
    let value = text(&root.join(DMI), file)?;
    if PLACEHOLDERS.contains(&&*value.to_lowercase()) {
        Err(FailureCause::Missing)
    } else {
        Ok(value)
    }
}

struct Machine {
    chassis: Option<Chassis>,
    model: Option<String>,
    board: Option<String>,
}

impl Machine {
    fn read(root: &Path, failures: &mut FailureLog) -> Self {
        // What ARM boards have instead.
        const DEVICE_TREE: &str = "proc/device-tree/model";
        if !root.join(DMI).exists()
            && let Ok(model) = fs::read_to_string(root.join(DEVICE_TREE))
        {
            let model = model.trim_end_matches('\0').to_owned();
            return Self {
                chassis: None,
                model: Some(model),
                board: None,
            };
        }
        let source = |file: &str| format!("/{DMI}/{file}");
        let named = |vendor: Result<String, _>, name: String| match vendor {
            // Some repeat their name in that of the product.
            Ok(vendor) => {
                let vendor = company::short_name(&vendor);
                if name.to_lowercase().starts_with(&vendor.to_lowercase()) {
                    name
                } else {
                    format!("{vendor} {name}")
                }
            }
            Err(_) => name,
        };
        let vendor = dmi(root, "sys_vendor");
        let board_name = dmi(root, "board_name");
        // Lenovo keeps the name that people know here, and a number where others have the name.
        let product = match &vendor {
            Ok(vendor) if vendor.eq_ignore_ascii_case("lenovo") => {
                dmi(root, "product_version").or_else(|_| dmi(root, "product_name"))
            }
            _ => dmi(root, "product_name"),
        };
        let kind = dmi(root, "chassis_type").and_then(|code| find_chassis(&code));
        let chassis = if is_virtual(&vendor, &product) {
            Some(Chassis::VirtualMachine)
        } else {
            failures.load("Type of computer", source("chassis_type"), kind)
        };
        let board = board_name.map(|name| named(dmi(root, "board_vendor"), name));
        let model = match (&product, &board) {
            // Sold as a board, which then has the longer name.
            (Ok(product), Ok(board)) if board.contains(product.as_str()) => Ok(board.clone()),
            (Ok(product), _) => Ok(named(vendor, product.clone())),
            (Err(_), Ok(board)) => Ok(board.clone()),
            (Err(cause), Err(_)) => Err(cause.clone()),
        };
        Self {
            chassis,
            model: failures.load("Model", source("product_name"), model),
            // Hypervisors do not pretend to have one.
            board: if chassis == Some(Chassis::VirtualMachine) {
                board.ok()
            } else {
                failures.load("Motherboard", source("board_name"), board)
            },
        }
    }
}

fn is_virtual(
    vendor: &Result<String, FailureCause>,
    product: &Result<String, FailureCause>,
) -> bool {
    const VENDORS: [&str; 5] = ["QEMU", "VMware", "innotek", "Xen", "Parallels"];
    let is_vendor = |vendor: &String| VENDORS.iter().any(|name| vendor.starts_with(name));
    let is_product = |product: &String| product.contains("Virtual") || product.contains("KVM");
    vendor.as_ref().is_ok_and(is_vendor) || product.as_ref().is_ok_and(is_product)
}

/// The numbers are those of the SMBIOS specification.
fn find_chassis(code: &str) -> Result<Chassis, FailureCause> {
    let code: u32 = code.parse().map_err(|_| FailureCause::Malformed)?;
    Ok(match code {
        3..=7 | 13 | 15 | 16 | 24 | 34..=36 => Chassis::Desktop,
        8..=10 | 14 | 31 | 32 => Chassis::Laptop,
        11 | 30 => Chassis::Tablet,
        17 | 23 | 25 | 28 | 29 => Chassis::Server,
        // "Other" and "unknown", among others.
        _ => return Err(FailureCause::Missing),
    })
}

fn read_firmware(root: &Path, failures: &mut FailureLog) -> FirmwareInfo {
    let efi = root.join(EFI);
    let uefi = efi.exists();
    let mut firmware = FirmwareInfo {
        uefi,
        secure_boot: uefi
            .then(|| {
                let state = fs::read(efi.join(SECURE_BOOT)).map_err(FailureCause::from);
                // The attributes of the variable take the first four bytes.
                let state = state.and_then(|bytes| match bytes[..] {
                    [_, _, _, _, state] => Ok(state == 1),
                    _ => Err(FailureCause::Malformed),
                });
                failures.load("Secure Boot", format!("/{EFI}/{SECURE_BOOT}"), state)
            })
            .flatten(),
        ..Default::default()
    };
    // Without it, there is nothing to say either, and `Machine` has said so.
    if root.join(DMI).exists() {
        let mut load = |what: &'static str, file: &str| {
            failures.load(what, format!("/{DMI}/{file}"), dmi(root, file))
        };
        firmware.vendor =
            load("Maker of the firmware", "bios_vendor").map(|name| company::short_name(&name));
        firmware.version = load("Version of the firmware", "bios_version");
        firmware.release = dmi(root, "bios_release").ok();
        firmware.date = load("Date of the firmware", "bios_date").map(|date| sortable_date(&date));
    }
    firmware
}

/// "10/16/2023", which half of the world reads the other way around, becomes "2023-10-16".
fn sortable_date(date: &str) -> String {
    let parts: Vec<&str> = date.split('/').collect();
    match parts[..] {
        [month, day, year] if year.len() == 4 => format!("{year}-{month:0>2}-{day:0>2}"),
        _ => date.to_owned(),
    }
}

fn read_pci_summary(root: &Path, pci_table: Option<&str>) -> (Option<String>, Option<u32>) {
    let Ok(entries) = fs::read_dir(root.join("sys/bus/pci/devices")) else {
        return (None, None);
    };
    let mut count = 0_u32;
    let mut chipset = None;
    let mut isa_bridge = None;
    let mut host_bridge = None;
    for entry in entries.flatten() {
        count += 1;
        let Some(table) = pci_table else {
            continue;
        };
        let path = entry.path();
        let (Some(vendor), Some(device)) = (read_hex(&path, "vendor"), read_hex(&path, "device"))
        else {
            continue;
        };
        let Some(raw) = pci_ids::find_device_raw(table, vendor, device) else {
            continue;
        };
        let vendor_name = pci_ids::find_vendor(table, vendor)
            .map(|name| short_pci_vendor(&name))
            .unwrap_or_default();
        if chipset.is_none()
            && let Some(idx) = raw.find("Chipset")
        {
            let prefix = raw[..idx + "Chipset".len()].trim();
            chipset = Some(join_vendor_name(&vendor_name, prefix));
        }
        let class = read_hex(&path, "class").map(|class| class >> 8);
        if isa_bridge.is_none() && class == Some(0x0601) {
            isa_bridge = Some(join_vendor_name(&vendor_name, &raw));
        } else if host_bridge.is_none() && class == Some(0x0600) {
            host_bridge = Some(join_vendor_name(&vendor_name, &raw));
        }
    }
    let chipset = chipset.or(isa_bridge).or(host_bridge);
    (chipset, (count > 0).then_some(count))
}

fn read_hex(device: &Path, file: &str) -> Option<u32> {
    let text = fs::read_to_string(device.join(file)).ok()?;
    u32::from_str_radix(text.trim().strip_prefix("0x")?, 16).ok()
}

fn short_pci_vendor(name: &str) -> String {
    if let Some((_, bracket)) = name.split_once('[')
        && let Some((short, _)) = bracket.split_once(']')
    {
        return short.trim().to_owned();
    }
    company::short_name(name)
}

fn join_vendor_name(vendor: &str, name: &str) -> String {
    if vendor.is_empty() || name.to_lowercase().starts_with(&vendor.to_lowercase()) {
        name.to_owned()
    } else {
        format!("{vendor} {name}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sysfs::testing::write;

    fn read_machine(files: &[(&str, &str)]) -> (Machine, Vec<String>) {
        let root = tempfile::tempdir().unwrap();
        write(&root.path().join(DMI), files);
        let mut failures = FailureLog::default();
        let machine = Machine::read(root.path(), &mut failures);
        let failures = failures.failures().iter();
        (machine, failures.map(|it| it.what.to_string()).collect())
    }

    #[test]
    fn a_computer_built_from_parts_is_called_like_its_board() {
        let (machine, failures) = read_machine(&[
            ("sys_vendor", "Micro-Star International Co., Ltd."),
            ("product_name", "MS-7C96"),
            ("board_vendor", "Micro-Star International Co., Ltd."),
            ("board_name", "A520M-A PRO (MS-7C96)"),
            ("chassis_type", "3"),
        ]);
        let name = Some("MSI A520M-A PRO (MS-7C96)".to_owned());
        assert_eq!((&machine.model, &machine.board), (&name, &name));
        assert_eq!(machine.chassis, Some(Chassis::Desktop));
        assert!(failures.is_empty());

        let (machine, _) = read_machine(&[
            ("sys_vendor", "System manufacturer"),
            ("product_name", "To Be Filled By O.E.M."),
            ("board_vendor", "ASUSTeK COMPUTER INC."),
            ("board_name", "PRIME B550"),
        ]);
        assert_eq!(machine.model.as_deref(), Some("ASUS PRIME B550"));
    }

    #[test]
    fn a_computer_sold_whole_is_called_by_its_own_name() {
        let model = |vendor, product, version| {
            let (machine, _) = read_machine(&[
                ("sys_vendor", vendor),
                ("product_name", product),
                ("product_version", version),
                ("board_name", "0XYZ"),
                ("chassis_type", "10"),
            ]);
            assert_eq!(machine.chassis, Some(Chassis::Laptop));
            machine.model.unwrap()
        };
        assert_eq!(model("Dell Inc.", "XPS 13", "1"), "Dell XPS 13");
        assert_eq!(model("HP", "HP EliteBook", "1"), "HP EliteBook");
        let lenovo = model("LENOVO", "20XW", "ThinkPad X1");
        assert_eq!(lenovo, "LENOVO ThinkPad X1");
    }

    #[test]
    fn a_virtual_machine_has_no_board_and_that_is_fine() {
        let (machine, failures) = read_machine(&[
            ("sys_vendor", "QEMU"),
            ("product_name", "Standard PC"),
            ("chassis_type", "1"),
        ]);
        assert_eq!(machine.chassis, Some(Chassis::VirtualMachine));
        assert_eq!(machine.model.as_deref(), Some("QEMU Standard PC"));
        assert!(failures.is_empty());
    }

    #[test]
    fn a_board_without_dmi_has_a_device_tree() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir_all(root.path().join("proc/device-tree")).unwrap();
        fs::write(root.path().join("proc/device-tree/model"), "Raspberry\0").unwrap();
        let mut failures = FailureLog::default();
        let machine = Machine::read(root.path(), &mut failures);
        assert_eq!(machine.model.as_deref(), Some("Raspberry"));
        assert_eq!(
            read_firmware(root.path(), &mut failures),
            FirmwareInfo::default()
        );
        assert_eq!(failures.failures(), []);
    }

    #[test]
    fn reads_the_firmware_and_the_system() {
        let root = tempfile::tempdir().unwrap();
        write(
            root.path(),
            &[
                (
                    "sys/class/dmi/id/bios_vendor",
                    "American Megatrends International, LLC.",
                ),
                ("sys/class/dmi/id/bios_version", "1.G0"),
                ("sys/class/dmi/id/bios_date", "10/16/2023"),
                (
                    "usr/lib/os-release",
                    "NAME=\"Fedora\"\nPRETTY_NAME=\"Fedora Linux 45\"",
                ),
            ],
        );
        let secure_boot = root.path().join(EFI).join(SECURE_BOOT);
        fs::create_dir_all(secure_boot.parent().unwrap()).unwrap();
        fs::write(&secure_boot, [6, 0, 0, 0, 1]).unwrap();
        let mut failures = FailureLog::default();
        let expected = FirmwareInfo {
            vendor: Some("American Megatrends".into()),
            version: Some("1.G0".into()),
            release: None,
            date: Some("2023-10-16".into()),
            uefi: true,
            secure_boot: Some(true),
        };
        assert_eq!(read_firmware(root.path(), &mut failures), expected);
        let os = read_os(root.path(), &mut failures);
        assert_eq!(os.as_deref(), Some("Fedora Linux 45"));
        assert_eq!(failures.failures(), []);

        fs::write(&secure_boot, [6]).unwrap();
        assert_eq!(read_firmware(root.path(), &mut failures).secure_boot, None);
        assert_eq!(failures.failures()[0].cause, FailureCause::Malformed);
    }

    #[test]
    fn reads_chipset_and_pci_device_count() {
        let root = tempfile::tempdir().unwrap();
        write(
            root.path(),
            &[
                ("sys/bus/pci/devices/0000:00:00.0/vendor", "0x1022"),
                ("sys/bus/pci/devices/0000:00:00.0/device", "0x1630"),
                ("sys/bus/pci/devices/0000:00:00.0/class", "0x060000"),
                ("sys/bus/pci/devices/0000:16:00.0/vendor", "0x1022"),
                ("sys/bus/pci/devices/0000:16:00.0/device", "0x43ee"),
                ("sys/bus/pci/devices/0000:16:00.0/class", "0x0c0330"),
            ],
        );
        let table = "\
1022  Advanced Micro Devices, Inc. [AMD]
\t1630  Renoir/Cezanne Root Complex
\t43ee  A520 Series Chipset USB 3.1 XHCI Controller
";
        let (chipset, count) = read_pci_summary(root.path(), Some(table));
        assert_eq!(chipset.as_deref(), Some("AMD A520 Series Chipset"));
        assert_eq!(count, Some(2));
    }
}
