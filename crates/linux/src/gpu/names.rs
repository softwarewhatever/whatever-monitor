//! What a graphics card is called, from the lists of IDs that Linux distributions include.

use std::fs;

use monitor_core::{FailureCause, FailureLog};

use super::card::Brand;
use crate::pci_ids;

/// The most precise one, since it tells apart models that share a chip. Only for AMD.
const AMD_NAMES: &str = "/usr/share/libdrm/amdgpu.ids";

pub(super) fn find(
    brand: Brand,
    vendor: u32,
    device: u32,
    revision: u32,
    pci_table: Option<&str>,
    failures: &mut FailureLog,
) -> String {
    let amd = || {
        let text = String::from_utf8_lossy(&fs::read(AMD_NAMES).ok()?).into_owned();
        find_amd(&text, device, revision)
    };
    let pci = || {
        let name = pci_ids::find_device(pci_table?, vendor, device)?;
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
            let source = format!("{}: {vendor:04x}:{device:04x}", pci_ids::source_path());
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
}
