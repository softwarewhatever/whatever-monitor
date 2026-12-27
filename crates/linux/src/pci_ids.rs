//! Lookup helpers for the PCI ID database shipped by Linux distributions.

use std::fs;

const PCI_NAMES: [&str; 2] = ["/usr/share/hwdata/pci.ids", "/usr/share/misc/pci.ids"];

pub(crate) fn source_path() -> &'static str {
    PCI_NAMES[0]
}

pub(crate) fn read_table() -> Option<String> {
    PCI_NAMES
        .into_iter()
        .find_map(|path| Some(String::from_utf8_lossy(&fs::read(path).ok()?).into_owned()))
}

pub(crate) fn find_vendor(text: &str, vendor: u32) -> Option<String> {
    text.lines().find_map(|line| {
        if line.starts_with(['\t', '#']) {
            return None;
        }
        let (id, name) = line.split_once("  ")?;
        (parse_hex(id) == Some(vendor)).then(|| name.trim().to_owned())
    })
}

/// Returns the raw device name for `vendor:device` from `pci.ids`.
pub(crate) fn find_device_raw(text: &str, vendor: u32, device: u32) -> Option<String> {
    text.lines()
        .skip_while(|line| line_id(line) != Some(vendor))
        .skip(1)
        .take_while(|line| line.starts_with(['\t', '#']))
        .filter_map(|line| line.strip_prefix('\t'))
        .find(|line| line_id(line) == Some(device))?
        .split_once("  ")
        .map(|(_, name)| name.trim().to_owned())
}

/// Returns the bracketed marketing name when present (e.g. "Radeon Vega" from
/// "Cezanne [Radeon Vega]"), otherwise the raw name.
pub(crate) fn find_device(text: &str, vendor: u32, device: u32) -> Option<String> {
    let name = find_device_raw(text, vendor, device)?;
    let sold_as = name
        .split_once('[')
        .and_then(|(_, rest)| rest.split_once(']'));
    Some(
        sold_as
            .map_or(name.as_str(), |(name, _)| name)
            .trim()
            .to_owned(),
    )
}

fn line_id(line: &str) -> Option<u32> {
    line.split_once("  ").and_then(|(id, _)| parse_hex(id))
}

fn parse_hex(text: &str) -> Option<u32> {
    u32::from_str_radix(text, 16).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "\
# List
1002  Advanced Micro Devices, Inc. [AMD/ATI]
\t1638  Cezanne [Radeon Vega]
\t\t1002 0001  Some board
\t1639  Unnamed chip
# Comment
\t1640  After it
1022  Advanced Micro Devices, Inc. [AMD]
\t43ee  A520 Series Chipset USB 3.1 XHCI Controller
8086  Intel Corporation
\t1641  Other
";

    #[test]
    fn finds_vendor_names() {
        assert_eq!(
            find_vendor(SAMPLE, 0x1002).as_deref(),
            Some("Advanced Micro Devices, Inc. [AMD/ATI]")
        );
        assert_eq!(
            find_vendor(SAMPLE, 0x8086).as_deref(),
            Some("Intel Corporation")
        );
        assert_eq!(find_vendor(SAMPLE, 0x9999), None);
    }

    #[test]
    fn finds_device_names_by_vendor() {
        assert_eq!(
            find_device(SAMPLE, 0x1002, 0x1638).as_deref(),
            Some("Radeon Vega")
        );
        assert_eq!(
            find_device_raw(SAMPLE, 0x1002, 0x1638).as_deref(),
            Some("Cezanne [Radeon Vega]")
        );
        assert_eq!(
            find_device(SAMPLE, 0x1002, 0x1639).as_deref(),
            Some("Unnamed chip")
        );
        assert_eq!(
            find_device(SAMPLE, 0x1002, 0x1640).as_deref(),
            Some("After it")
        );
        assert_eq!(
            find_device(SAMPLE, 0x1002, 0x1641),
            None,
            "it is from another vendor"
        );
        assert_eq!(
            find_device(SAMPLE, 0x8086, 0x1641).as_deref(),
            Some("Other")
        );
    }
}
