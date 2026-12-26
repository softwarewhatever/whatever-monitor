//! How fast a device is connected to the rest of the machine.

use std::{borrow::Cow, path::Path};

use monitor_core::{FailureCause, FailureLog, PcieLink, PcieLinks};

use crate::sysfs::Attribute;

pub(crate) struct LinkFiles {
    speed: Attribute,
    lanes: Attribute,
    max_speed: Attribute,
    max_lanes: Attribute,
}

impl LinkFiles {
    pub(crate) fn open(device: &Path) -> Self {
        let open = |name| Attribute::open(device.join(name));
        Self {
            speed: open("current_link_speed"),
            lanes: open("current_link_width"),
            max_speed: open("max_link_speed"),
            max_lanes: open("max_link_width"),
        }
    }

    /// `None`, without a failure, for a device that is not connected through PCIe.
    pub(crate) fn load(
        &self,
        what: impl Into<Cow<'static, str>>,
        failures: &mut FailureLog,
    ) -> Option<PcieLinks> {
        match self.read() {
            Err(FailureCause::Missing) => None,
            link => self.speed.load(what, link, failures),
        }
    }

    fn read(&self) -> Result<PcieLinks, FailureCause> {
        Ok(PcieLinks {
            current: read_link(&self.speed, &self.lanes)?,
            max: read_link(&self.max_speed, &self.max_lanes)?,
        })
    }
}

/// Missing for a device that is not really connected through PCIe: it has no lanes.
fn read_link(speed: &Attribute, lanes: &Attribute) -> Result<PcieLink, FailureCause> {
    // Such as "8.0 GT/s PCIe", or "Unknown".
    let speed = speed.text()?;
    let speed = speed.split(' ').next().and_then(|speed| speed.parse().ok());
    let lanes = lanes.number()?;
    match speed {
        // A device that does not answer seems to report more.
        Some(speed) if (1..=32).contains(&lanes) => Ok(PcieLink {
            speed,
            lanes: lanes as u32,
        }),
        _ => Err(FailureCause::Missing),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sysfs::testing::write;

    #[test]
    fn a_link_without_lanes_is_not_a_link() {
        let folder = tempfile::tempdir().unwrap();
        write(
            folder.path(),
            &[
                ("max_link_speed", "16.0 GT/s PCIe"),
                ("max_link_width", "16"),
                ("current_link_speed", "Unknown"),
                ("current_link_width", "0"),
            ],
        );
        let link = LinkFiles::open(folder.path());
        let mut failures = FailureLog::default();
        assert_eq!(link.load("PCIe link", &mut failures), None);
        assert_eq!(failures.failures(), []);
    }
}
