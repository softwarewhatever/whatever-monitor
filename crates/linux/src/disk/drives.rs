//! Which disks there are, and what they are.

use std::{
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};

use monitor_core::{DiskConnection, DiskInfo, DiskKind, FailureCause, FailureLog};

use super::activity::SECTOR;

const BLOCK_DEVICES: &str = "/sys/block";
/// What udev knows about each device, by its number.
const UDEV: &str = "/run/udev/data";

/// The disks that are there, each with a `T` that is kept for as long as it is.
pub(crate) struct Drives<T> {
    root: PathBuf,
    /// Those that can be taken out last, so that plugging one in does not move the others.
    known: Vec<Drive<T>>,
}

pub(crate) struct Drive<T> {
    identity: Identity,
    pub(crate) info: Arc<DiskInfo>,
    pub(crate) state: T,
    /// What could not be found out about it.
    pub(crate) failures: FailureLog,
}

/// Tells a disk from another that had the same name before, or from a card reader with another card.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Identity {
    name: String,
    /// Counts every disk and card since boot. Older kernels do not have it.
    sequence: Option<u64>,
    size: u64,
}

impl<T> Default for Drives<T> {
    fn default() -> Self {
        Self::new(BLOCK_DEVICES)
    }
}

impl<T> Drives<T> {
    fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            known: Vec::new(),
        }
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = &Drive<T>> {
        self.known.iter()
    }

    pub(crate) fn iter_mut(&mut self) -> impl Iterator<Item = &mut Drive<T>> {
        self.known.iter_mut()
    }

    /// Forgets the disks that are gone. For each new one, `open` is given its folder.
    pub(crate) fn refresh(
        &mut self,
        failures: &mut FailureLog,
        open: impl Fn(&Path, &DiskInfo) -> T,
    ) {
        let entries = fs::read_dir(&self.root).map_err(FailureCause::from);
        let source = self.root.display().to_string();
        let entries = failures.load("Disks", source, entries);
        let mut known = std::mem::take(&mut self.known);
        for entry in entries.into_iter().flatten().flatten() {
            let link = entry.path();
            let Some(identity) = Identity::read(&link) else {
                continue;
            };
            let same = known.iter().position(|drive| drive.identity == identity);
            if let Some(index) = same {
                self.known.push(known.swap_remove(index));
                continue;
            }
            // It may be gone already.
            let Ok(path) = fs::canonicalize(&link) else {
                continue;
            };
            let mut failures = FailureLog::default();
            let info = describe(&path, &identity, &mut failures);
            self.known.push(Drive {
                state: open(&path, &info),
                info: info.into(),
                identity,
                failures,
            });
        }
        self.known.sort_by(|a, b| {
            let order = |drive: &Drive<T>| (drive.info.removable, drive.identity.name.clone());
            order(a).cmp(&order(b))
        });
    }
}

impl Identity {
    /// `None` if it is not a disk with anything in it.
    fn read(link: &Path) -> Option<Self> {
        let name = link.file_name()?.to_str()?;
        let target = fs::read_link(link).ok()?;
        if !is_disk(name, &target) || number(link, "hidden") == Some(1) {
            return None;
        }
        let size = number(link, "size")? * SECTOR;
        // Zero for a card reader without a card.
        (size > 0).then(|| Self {
            name: name.to_owned(),
            sequence: number(link, "diskseq"),
            size,
        })
    }
}

fn is_disk(name: &str, target: &Path) -> bool {
    // Optical and floppy drives. The kernel lists the parts of soldered storage that hold only the
    // firmware as if they were separate disks.
    let is_other = name.starts_with("sr")
        || name.starts_with("fd")
        || (name.starts_with("mmcblk") && name.contains("boot"));
    !is_made_up(target) && !is_other
}

/// Such as loop devices, compressed RAM, and disks made of others.
pub(super) fn is_made_up(path: &Path) -> bool {
    let has = |folder: &str| path.iter().any(|part| part == folder);
    // A disk that can be reached in several ways belongs to none of them, so the kernel also calls it
    // virtual.
    has("virtual") && !has("nvme-subsystem")
}

fn describe(path: &Path, identity: &Identity, failures: &mut FailureLog) -> DiskInfo {
    let name = &identity.name;
    let connection = find_connection(path, name);
    let source = |file: &str| path.join(file).display().to_string();
    let model = match connection {
        // A virtual machine's has none.
        Some(DiskConnection::Virtual) => None,
        _ => {
            let model = read_model(path, connection);
            failures.load(format!("Model of {name}"), source("device"), model)
        }
    };
    let rotational = number(path, "queue/rotational").ok_or(FailureCause::Missing);
    let rotational = failures.load(
        format!("Type of {name}"),
        source("queue/rotational"),
        rotational,
    );
    let kind = match (rotational, connection) {
        // They report whatever they like.
        (_, Some(DiskConnection::Virtual | DiskConnection::Mmc)) => None,
        (Some(0), _) => Some(DiskKind::Ssd),
        // What the kernel assumes unless told otherwise, and USB sticks do not tell.
        (Some(1), Some(DiskConnection::Sata | DiskConnection::Scsi)) => Some(DiskKind::HardDisk),
        _ => None,
    };
    DiskInfo {
        name: name.clone(),
        model,
        size: identity.size,
        kind,
        connection,
        removable: number(path, "removable") == Some(1) || connection == Some(DiskConnection::Usb),
    }
}

fn find_connection(path: &Path, name: &str) -> Option<DiskConnection> {
    let passes = |bus: &str| {
        path.iter()
            .filter_map(|part| part.to_str())
            .any(|part| part.starts_with(bus))
    };
    Some(if name.starts_with("nvme") {
        DiskConnection::Nvme
    } else if name.starts_with("mmcblk") {
        DiskConnection::Mmc
    } else if passes("usb") {
        DiskConnection::Usb
    } else if passes("virtio") {
        DiskConnection::Virtual
    } else if text(path, "device/vendor").as_deref() == Ok("ATA") {
        DiskConnection::Sata
    } else if name.starts_with("sd") {
        DiskConnection::Scsi
    } else {
        return None;
    })
}

fn read_model(path: &Path, connection: Option<DiskConnection>) -> Result<String, FailureCause> {
    let model = || text(path, "device/model");
    match connection {
        // The kernel cuts it short after 16 letters.
        Some(DiskConnection::Sata) => {
            udev_property(path, "ID_MODEL_ENC").map_or_else(model, |name| Ok(unescape(&name)))
        }
        Some(DiskConnection::Mmc) => text(path, "device/name"),
        Some(DiskConnection::Usb | DiskConnection::Scsi) => {
            let vendor = text(path, "device/vendor");
            Ok(match (vendor, model()?) {
                (Ok(vendor), model) if !model.starts_with(&vendor) => format!("{vendor} {model}"),
                (_, model) => model,
            })
        }
        _ => model(),
    }
}

/// Spaces and the like are written as "\x20".
fn unescape(text: &str) -> String {
    let mut parts = text.split("\\x");
    let mut plain = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        let code = part
            .get(..2)
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        match code {
            Some(code) => {
                plain.push(code.into());
                plain.push_str(&part[2..]);
            }
            None => plain.push_str(part),
        }
    }
    plain.trim().to_owned()
}

/// What udev found out by asking the disk itself.
pub(crate) fn udev_property(disk: &Path, key: &str) -> Option<String> {
    let number = text(disk, "dev").ok()?;
    let properties = fs::read_to_string(format!("{UDEV}/b{number}")).ok()?;
    let mut properties = properties
        .lines()
        .filter_map(|line| line.strip_prefix("E:")?.split_once('='));
    let (_, value) = properties.find(|(name, _)| *name == key)?;
    Some(value.to_owned())
}

/// An empty file is as good as none.
pub(crate) fn text(folder: &Path, file: &str) -> Result<String, FailureCause> {
    let text = fs::read_to_string(folder.join(file))?;
    match text.trim() {
        "" => Err(FailureCause::Missing),
        text => Ok(text.to_owned()),
    }
}

fn number(folder: &Path, file: &str) -> Option<u64> {
    text(folder, file).ok()?.parse().ok()
}

#[cfg(test)]
pub(crate) mod testing {
    use std::{fs, os::unix::fs::symlink, path::Path};

    use super::Drives;
    use crate::sysfs::testing::write;

    /// A fake `/sys`, where disks can come and go.
    pub(crate) struct Machine(pub(crate) tempfile::TempDir);

    impl Machine {
        pub(crate) fn new() -> Self {
            let folder = tempfile::tempdir().unwrap();
            fs::create_dir(folder.path().join("block")).unwrap();
            Self(folder)
        }

        pub(crate) fn drives<T>(&self) -> Drives<T> {
            Drives::new(self.0.path().join("block"))
        }

        /// `path` is that of its folder, whose name is the disk's.
        pub(crate) fn add(&self, path: &str, files: &[(&str, &str)]) {
            write(&self.0.path().join(path), files);
            let name = Path::new(path).file_name().unwrap();
            let link = self.0.path().join("block").join(name);
            symlink(Path::new("..").join(path), link).unwrap();
        }

        pub(crate) fn remove(&self, name: &str) {
            fs::remove_file(self.0.path().join("block").join(name)).unwrap();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{testing::Machine, *};

    fn infos(drives: &Drives<()>) -> Vec<DiskInfo> {
        drives.iter().map(|drive| (*drive.info).clone()).collect()
    }

    fn refresh(drives: &mut Drives<()>) {
        let mut failures = FailureLog::default();
        drives.refresh(&mut failures, |_, _| ());
        assert_eq!(failures.failures(), []);
    }

    const STICK: [(&str, &str); 6] = [
        ("size", "4"),
        ("removable", "1"),
        ("diskseq", "7"),
        ("queue/rotational", "1"),
        ("device/vendor", "SanDisk "),
        ("device/model", "Cruzer Blade    "),
    ];

    #[test]
    fn describes_each_kind_of_disk() {
        let machine = Machine::new();
        machine.add("devices/pci0/usb5/5-1/sda", &STICK);
        machine.add(
            "devices/pci0/nvme/nvme0/nvme0n1",
            &[
                ("size", "2"),
                ("removable", "0"),
                ("queue/rotational", "0"),
                ("device/model", "WD_BLACK SN770"),
            ],
        );
        machine.add(
            "devices/pci0/ata1/host0/sdb",
            &[
                ("size", "8"),
                ("queue/rotational", "1"),
                ("device/vendor", "ATA     "),
                ("device/model", "ST1000DM010-2EP1"),
            ],
        );
        machine.add(
            "devices/pci0/virtio3/vda",
            &[("size", "2"), ("queue/rotational", "1")],
        );
        let mut drives = machine.drives();
        refresh(&mut drives);
        let disk = |name: &str, model: &str, size, kind, connection, removable| DiskInfo {
            name: name.into(),
            model: Some(model.to_owned()).filter(|model| !model.is_empty()),
            size,
            kind,
            connection: Some(connection),
            removable,
        };
        let (ssd, hard_disk) = (Some(DiskKind::Ssd), Some(DiskKind::HardDisk));
        let expected = [
            disk(
                "nvme0n1",
                "WD_BLACK SN770",
                1024,
                ssd,
                DiskConnection::Nvme,
                false,
            ),
            disk(
                "sdb",
                "ST1000DM010-2EP1",
                4096,
                hard_disk,
                DiskConnection::Sata,
                false,
            ),
            disk("vda", "", 1024, None, DiskConnection::Virtual, false),
            disk(
                "sda",
                "SanDisk Cruzer Blade",
                2048,
                None,
                DiskConnection::Usb,
                true,
            ),
        ];
        assert_eq!(infos(&drives), expected);
        let failures = drives.iter().map(|drive| drive.failures.failures().len());
        assert_eq!(failures.sum::<usize>(), 0);
    }

    #[test]
    fn leaves_out_what_is_not_a_disk() {
        let machine = Machine::new();
        machine.add("devices/virtual/block/zram0", &[("size", "2")]);
        machine.add("devices/virtual/block/dm-0", &[("size", "2")]);
        machine.add("devices/pci0/ata2/sr0", &[("size", "2")]);
        machine.add("devices/mmc0/mmcblk0boot0", &[("size", "2")]);
        machine.add("devices/pci0/usb1/sdc", &[("size", "0")]);
        machine.add("devices/pci0/nvme0c0n1", &[("size", "2"), ("hidden", "1")]);
        machine.add(
            "devices/virtual/nvme-subsystem/nvme-subsys0/nvme0n1",
            &[("size", "2"), ("hidden", "0")],
        );
        let mut drives = machine.drives();
        refresh(&mut drives);
        let names: Vec<_> = infos(&drives).into_iter().map(|info| info.name).collect();
        assert_eq!(names, ["nvme0n1"]);
        let missing = drives.iter().next().unwrap().failures.failures();
        let missing: Vec<_> = missing.iter().map(|failure| &*failure.what).collect();
        assert_eq!(missing, ["Model of nvme0n1", "Type of nvme0n1"]);
    }

    #[test]
    fn a_disk_keeps_its_state_until_it_is_replaced() {
        let machine = Machine::new();
        machine.add("devices/usb1/sda", &STICK);
        let mut drives: Drives<u32> = machine.drives();
        let mut failures = FailureLog::default();
        drives.refresh(&mut failures, |_, _| 1);
        drives.refresh(&mut failures, |_, _| 2);
        let states = |drives: &Drives<u32>| drives.iter().map(|drive| drive.state).collect();
        let kept: Vec<_> = states(&drives);
        assert_eq!(kept, [1]);

        machine.remove("sda");
        let mut other = STICK;
        other[2] = ("diskseq", "8");
        machine.add("devices/usb2/sda", &other);
        drives.refresh(&mut failures, |_, _| 3);
        let replaced: Vec<_> = states(&drives);
        assert_eq!(replaced, [3]);

        machine.remove("sda");
        drives.refresh(&mut failures, |_, _| 4);
        assert!(drives.iter().next().is_none());
        assert_eq!(failures.failures(), [], "being taken out is not a failure");
    }

    #[test]
    fn decodes_names_from_udev() {
        assert_eq!(
            unescape(r"Samsung\x20SSD\x20870\x20\x20"),
            "Samsung SSD 870"
        );
        assert_eq!(unescape(r"A\xzz\x"), "Azz");
    }
}
