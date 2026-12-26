//! The screens that are connected. Each one describes itself in a block of data called EDID.

use std::{fs, path::Path};

use monitor_core::{Display, FailureCause, FailureLog};

use crate::disk::drives::text;

const CONNECTORS: &str = "class/drm";

/// In the order of their connectors. A machine without graphics has none.
pub(super) fn read(sys: &Path, failures: &mut FailureLog) -> Vec<Display> {
    let folder = sys.join(CONNECTORS);
    let entries = fs::read_dir(&folder).into_iter().flatten().flatten();
    let mut displays: Vec<Display> = entries
        .filter_map(|entry| {
            // Such as "card1-HDMI-A-1", next to the cards themselves.
            let name = entry.file_name().into_string().ok()?;
            let (_, connector) = name.strip_prefix("card")?.split_once('-')?;
            let path = entry.path();
            let is_connected = text(&path, "status").as_deref() == Ok("connected");
            is_connected.then(|| describe(&path, connector, failures))
        })
        .collect();
    displays.sort_by(|a, b| a.connector.cmp(&b.connector));
    displays
}

fn describe(path: &Path, connector: &str, failures: &mut FailureLog) -> Display {
    let source = |file: &str| path.join(file).display().to_string();
    let edid = fs::read(path.join("edid")).map_err(FailureCause::from);
    let edid = edid.and_then(|bytes| match bytes.len() {
        0 => Err(FailureCause::Missing),
        _ => Edid::parse(&bytes).ok_or(FailureCause::Malformed),
    });
    let edid = failures.load(format!("Description of {connector}"), source("edid"), edid);
    let edid = edid.unwrap_or_default();
    // The first one is the one it prefers.
    let resolution = text(path, "modes").and_then(|modes| {
        let mode = modes.lines().next().and_then(parse_mode);
        mode.ok_or(FailureCause::Malformed)
    });
    Display {
        connector: connector.to_owned(),
        name: edid.name,
        resolution: failures.load(
            format!("Resolution of {connector}"),
            source("modes"),
            resolution,
        ),
        diagonal_inches: edid.diagonal_inches,
    }
}

/// "1920x1080", with an "i" at the end if it is interlaced.
fn parse_mode(mode: &str) -> Option<(u32, u32)> {
    let (width, height) = mode.trim_end_matches('i').split_once('x')?;
    Some((width.parse().ok()?, height.parse().ok()?))
}

#[derive(Debug, Default, PartialEq)]
struct Edid {
    /// Many of those built into laptops have none.
    name: Option<String>,
    /// Projectors have none.
    diagonal_inches: Option<f32>,
}

impl Edid {
    const MAGIC: [u8; 8] = [0, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0];
    /// Each has 18 bytes, and is either a mode or a text.
    const DESCRIPTORS: [usize; 4] = [54, 72, 90, 108];
    const NAME: [u8; 5] = [0, 0, 0, 0xfc, 0];

    fn parse(bytes: &[u8]) -> Option<Self> {
        let bytes: &[u8; 128] = bytes.first_chunk()?;
        if !bytes.starts_with(&Self::MAGIC) {
            return None;
        }
        let descriptors = Self::DESCRIPTORS.map(|start| &bytes[start..start + 18]);
        let name = descriptors.iter().find_map(|descriptor| {
            let text = descriptor.strip_prefix(&Self::NAME)?;
            let text = text.split(|byte| *byte == b'\n').next()?;
            let text = String::from_utf8_lossy(text).trim().to_owned();
            (!text.is_empty()).then_some(text)
        });
        // In centimeters, which is not precise, but modes often lie about it.
        let [width, height] = [bytes[21], bytes[22]].map(f32::from);
        Some(Self {
            name,
            diagonal_inches: (width > 0. && height > 0.).then(|| width.hypot(height) / 2.54),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sysfs::testing::write;

    /// What an MSI G2712F says, without what is not read.
    fn edid() -> [u8; 128] {
        let mut bytes = [0; 128];
        bytes[..8].copy_from_slice(&Edid::MAGIC);
        bytes[21..23].copy_from_slice(&[60, 34]);
        bytes[90..95].copy_from_slice(&Edid::NAME);
        bytes[95..108].copy_from_slice(b"MSI G2712F\n  ");
        bytes
    }

    #[test]
    fn lists_the_screens_that_are_connected() {
        let sys = tempfile::tempdir().unwrap();
        let folder = sys.path().join(CONNECTORS);
        write(
            &folder,
            &[
                ("version", "drm"),
                ("card1/dev", "226:1"),
                ("card1-HDMI-A-1/status", "connected"),
                ("card1-HDMI-A-1/modes", "1920x1080\n1280x720"),
                ("card1-DP-1/status", "disconnected"),
                ("card1-DVI-D-1/status", "connected"),
                ("card1-DVI-D-1/modes", "1024x768i"),
            ],
        );
        fs::write(folder.join("card1-HDMI-A-1/edid"), edid()).unwrap();
        fs::write(folder.join("card1-DVI-D-1/edid"), "").unwrap();
        let mut failures = FailureLog::default();
        let displays = read(sys.path(), &mut failures);
        let [dvi, hdmi] = &displays[..] else {
            panic!("{displays:?}");
        };
        assert_eq!(hdmi.connector, "HDMI-A-1");
        assert_eq!(hdmi.name.as_deref(), Some("MSI G2712F"));
        assert_eq!(hdmi.resolution, Some((1920, 1080)));
        assert_eq!(hdmi.diagonal_inches.unwrap().round(), 27.);
        assert_eq!((&dvi.name, dvi.resolution), (&None, Some((1024, 768))));
        let [failure] = failures.failures() else {
            panic!("{failures:?}");
        };
        assert_eq!(failure.what, "Description of DVI-D-1");
        assert_eq!(failure.cause, FailureCause::Missing);
    }

    #[test]
    fn a_projector_has_no_size_and_garbage_no_description() {
        let mut bytes = edid();
        bytes[21] = 0;
        assert_eq!(Edid::parse(&bytes).unwrap().diagonal_inches, None);
        bytes[0] = 1;
        assert_eq!(Edid::parse(&bytes), None);
        assert_eq!(Edid::parse(&edid()[..100]), None);
    }
}
