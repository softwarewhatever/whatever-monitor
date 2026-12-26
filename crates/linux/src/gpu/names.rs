//! What a graphics card is called, from the lists of IDs that Linux distributions include.

use std::fs;

use monitor_core::{FailureCause, FailureLog};

use super::card::Brand;

/// The most precise one, since it tells apart models that share a chip. Only for AMD.
const AMD_NAMES: &str = "/usr/share/libdrm/amdgpu.ids";
const PCI_NAMES: [&str; 2] = ["/usr/share/hwdata/pci.ids", "/usr/share/misc/pci.ids"];

pub(super) fn find(
    brand: Brand,
    vendor: u32,
    device: u32,
    revision: u32,
    failures: &mut FailureLog,
) -> String {
    let read = |path: &str| Some(String::from_utf8_lossy(&fs::read(path).ok()?).into_owned());
    let amd = || find_amd(&read(AMD_NAMES)?, device, revision);
    let pci = || {
        let text = PCI_NAMES.into_iter().find_map(read)?;
        let name = find_pci(&text, vendor, device)?;
        Some(match brand.label() {
            Some(label) => format!("{label} {name}"),
            None => name,
        })
    };
    (brand == Brand::Amd)
        .then(amd)
        .flatten()
        .or_else(pci)
        .unwrap_or_else(|| {
            let source = format!("{}: {vendor:04x}:{device:04x}", PCI_NAMES[0]);
            failures.add("Name", source, FailureCause::Missing);
            match brand.label() {
                Some(label) => format!("{label} graphics ({device:04x})"),
                None => format!("Graphics ({vendor:04x}:{device:04x})"),
            }
        })
}

/// Lines such as "73BF, C1, AMD Radeon RX 6800 XT", with tabs.
fn find_amd(text: &str, device: u32, revision: u32) -> Option<String> {
    text.lines().find_map(|line| {
        let mut fields = line.splitn(3, ',').map(str::trim);
        let mut is = |id| fields.next().and_then(parse_hex) == Some(id);
        let found = is(device) && is(revision);
        found.then(|| fields.next().map(str::to_owned))?
    })
}

/// Each vendor's line is followed by those of its devices, which start with one tab.
fn find_pci(text: &str, vendor: u32, device: u32) -> Option<String> {
    let id = |line: &str| line.split_once("  ").and_then(|(id, _)| parse_hex(id));
    let name = text
        .lines()
        .skip_while(|line| id(line) != Some(vendor))
        .skip(1)
        .take_while(|line| line.starts_with(['\t', '#']))
        .filter_map(|line| line.strip_prefix('\t'))
        .find(|line| id(line) == Some(device))?
        .split_once("  ")?
        .1;
    // "Navi 21 [Radeon RX 6800/6800 XT]": the name of the chip, and what it is sold as.
    let sold_as = name
        .split_once('[')
        .and_then(|(_, rest)| rest.split_once(']'));
    Some(sold_as.map_or(name, |(name, _)| name).trim().to_owned())
}

fn parse_hex(text: &str) -> Option<u32> {
    u32::from_str_radix(text, 16).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_amd_names_by_revision() {
        let text = "# List\n\n1.0.0\n73BF,\tC0,\tAMD Radeon RX 6900 XT\n\
                    73BF,\tC1,\tAMD Radeon RX 6800 XT\n";
        let name = |device, revision| find_amd(text, device, revision);
        assert_eq!(name(0x73bf, 0xc1).unwrap(), "AMD Radeon RX 6800 XT");
        assert_eq!(name(0x73bf, 0xff), None);
        assert_eq!(name(0x1638, 0xc0), None);
    }

    #[test]
    fn finds_pci_names_by_vendor() {
        let text = "# List\n1002  Advanced Micro Devices\n\t1638  Cezanne [Radeon Vega]\n\
                    \t\t1002 0001  Some board\n\t1639  Unnamed chip\n# Comment\n\
                    \t1640  After it\n8086  Intel\n\t1641  Other\n";
        let name = |vendor, device| find_pci(text, vendor, device);
        assert_eq!(name(0x1002, 0x1638).unwrap(), "Radeon Vega");
        assert_eq!(name(0x1002, 0x1639).unwrap(), "Unnamed chip");
        assert_eq!(name(0x1002, 0x1640).unwrap(), "After it");
        assert_eq!(name(0x1002, 0x1641), None, "it is from another vendor");
        assert_eq!(name(0x8086, 0x1641).unwrap(), "Other");
    }
}
