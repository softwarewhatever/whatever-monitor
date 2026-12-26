//! What is mounted from each disk, and how full it is.

use std::{
    ffi::CString,
    fs, io,
    mem::MaybeUninit,
    path::{Path, PathBuf},
};

use monitor_core::{FailureCause, FailureLog, Volume, VolumeSpace};

use super::drives;

const MOUNTS: &str = "/proc/self/mountinfo";
const SYS: &str = "/sys";

/// The volumes that are mounted, each with the disks it is on.
pub(super) struct Volumes(Vec<(Vec<String>, Volume)>);

impl Volumes {
    pub(super) fn on(&self, disk: &str) -> Vec<Volume> {
        let on_disk = |(disks, _): &&(Vec<String>, Volume)| disks.iter().any(|name| name == disk);
        let volumes = self.0.iter().filter(on_disk);
        volumes.map(|(_, volume)| volume.clone()).collect()
    }
}

pub(super) fn read(failures: &mut FailureLog) -> Volumes {
    // Not `sysfs::read`, since one strange name would then hide all the others.
    let text = fs::read(MOUNTS).map_err(FailureCause::from);
    let text = failures.load("Volumes", MOUNTS, text).unwrap_or_default();
    let mounts = parse(&String::from_utf8_lossy(&text));
    let volumes = find_volumes(mounts, Path::new(SYS));
    Volumes(
        volumes
            .into_iter()
            .map(|(disks, mount)| {
                let what = format!("Space of {}", mount.point);
                let space = failures.load(what, mount.point.clone(), read_space(&mount.point));
                let volume = Volume {
                    mount_point: mount.point,
                    filesystem: mount.filesystem,
                    space,
                };
                (disks, volume)
            })
            .collect(),
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Mount {
    /// Such as "259:3". The major one is zero if the filesystem does not use one device directly.
    device: String,
    /// Such as "/dev/nvme0n1p3".
    pub(crate) source: String,
    pub(crate) point: String,
    pub(crate) filesystem: String,
}

/// Fields: ID, parent, device, root, mount point, options, any number of optional ones, a dash,
/// filesystem, source and more options.
pub(crate) fn parse(text: &str) -> Vec<Mount> {
    let mount = |line: &str| {
        let (mount, filesystem) = line.split_once(" - ")?;
        let mut mount = mount.split(' ').skip(2);
        let mut filesystem = filesystem.split(' ');
        Some(Mount {
            device: mount.next()?.to_owned(),
            point: unescape(mount.nth(1)?),
            filesystem: filesystem.next()?.to_owned(),
            source: unescape(filesystem.next()?),
        })
    };
    text.lines().filter_map(mount).collect()
}

/// Spaces and the like are written as "\040".
fn unescape(text: &str) -> String {
    let mut parts = text.split('\\');
    let mut plain = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        let code = part
            .get(..3)
            .and_then(|code| u8::from_str_radix(code, 8).ok());
        match code {
            Some(code) => {
                plain.push(code.into());
                plain.push_str(&part[3..]);
            }
            None => {
                plain.push('\\');
                plain.push_str(part);
            }
        }
    }
    plain
}

/// The mounts that are on any disk, once each, in the order of where they are.
fn find_volumes(mounts: Vec<Mount>, sys: &Path) -> Vec<(Vec<String>, Mount)> {
    let mut volumes: Vec<(PathBuf, Mount)> = Vec::new();
    for mount in mounts {
        let Some(device) = find_device(&mount, sys) else {
            continue;
        };
        match volumes.iter_mut().find(|(other, _)| *other == device) {
            Some((_, known)) if mount.point.len() < known.point.len() => *known = mount,
            Some(_) => {}
            None => volumes.push((device, mount)),
        }
    }
    let mut volumes: Vec<_> = volumes
        .into_iter()
        .map(|(device, mount)| (disks_under(&device), mount))
        .filter(|(disks, _)| !disks.is_empty())
        .collect();
    volumes.sort_by(|(_, a), (_, b)| a.point.cmp(&b.point));
    volumes
}

/// The folder of a mount's device. `None` if it has none, such as for a filesystem in RAM.
fn find_device(mount: &Mount, sys: &Path) -> Option<PathBuf> {
    let link = if mount.device.starts_with("0:") {
        // Btrfs, which may use several. The source may be a link, such as "/dev/mapper/home".
        let device = Path::new(&mount.source);
        let device = device.starts_with("/dev").then_some(device)?;
        let device = fs::canonicalize(device).unwrap_or_else(|_| device.to_owned());
        sys.join("class/block").join(device.file_name()?)
    } else {
        sys.join("dev/block").join(&mount.device)
    };
    fs::canonicalize(link).ok()
}

/// The names of the disks that a device is on. None for a file mounted as if it were a disk.
/// Encryption, LVM and RAID put more devices in between.
fn disks_under(device: &Path) -> Vec<String> {
    let below = fs::read_dir(device.join("slaves")).into_iter().flatten();
    let mut disks: Vec<String> = below
        .filter_map(|entry| fs::canonicalize(entry.ok()?.path()).ok())
        .flat_map(|device| disks_under(&device))
        .collect();
    if disks.is_empty() {
        let is_partition = device.join("partition").exists();
        let disk = if is_partition {
            device.parent()
        } else {
            Some(device)
        };
        let disk = disk.filter(|disk| !drives::is_made_up(disk));
        let name = disk
            .and_then(Path::file_name)
            .and_then(|name| name.to_str());
        disks.extend(name.map(str::to_owned));
    }
    disks.sort_unstable();
    disks.dedup();
    disks
}

pub(crate) fn read_space(path: &str) -> Result<VolumeSpace, FailureCause> {
    let path = CString::new(path).map_err(|_| FailureCause::Malformed)?;
    let mut stats = MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: the path ends in a zero, and `stats` is as large as the call expects.
    if unsafe { libc::statvfs(path.as_ptr(), stats.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error().into());
    }
    // SAFETY: the call succeeded, so it has filled them in.
    let stats = unsafe { stats.assume_init() };
    let bytes = |blocks: libc::fsblkcnt_t| blocks.saturating_mul(stats.f_frsize);
    Ok(VolumeSpace {
        used: bytes(stats.f_blocks.saturating_sub(stats.f_bfree)),
        available: bytes(stats.f_bavail),
        total: bytes(stats.f_blocks),
    })
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;

    use super::*;
    use crate::sysfs::testing::write;

    #[test]
    fn parses_mounts() {
        let mounts = parse(
            "46 1 0:38 /root / rw,relatime shared:1 - btrfs /dev/nvme0n1p3 rw,ssd\n\
             73 46 259:2 / /run/media/My\\040Disk rw - ext4 /dev/nvme0n1p2 rw\n\
             bad line\n",
        );
        let mount = |device: &str, source: &str, point: &str, filesystem: &str| Mount {
            device: device.into(),
            source: source.into(),
            point: point.into(),
            filesystem: filesystem.into(),
        };
        let expected = [
            mount("0:38", "/dev/nvme0n1p3", "/", "btrfs"),
            mount("259:2", "/dev/nvme0n1p2", "/run/media/My Disk", "ext4"),
        ];
        assert_eq!(mounts, expected);
        assert_eq!(unescape(r"a\134b\9"), r"a\b\9");
    }

    /// Two disks with a partition each. A RAID of both holds `/home`, and the second one `/`.
    #[test]
    fn finds_the_disks_of_each_volume() {
        let folder = tempfile::tempdir().unwrap();
        let sys = folder.path();
        write(&sys.join("devices/sda/sda1"), &[("partition", "1")]);
        write(&sys.join("devices/sdb/sdb1"), &[("partition", "1")]);
        write(&sys.join("devices/sdb/sdb2"), &[("partition", "2")]);
        write(&sys.join("devices/virtual/loop0"), &[("size", "2")]);
        let slaves = sys.join("devices/virtual/md0/slaves");
        fs::create_dir_all(&slaves).unwrap();
        fs::create_dir_all(sys.join("dev/block")).unwrap();
        fs::create_dir_all(sys.join("class/block")).unwrap();
        symlink(sys.join("devices/sda/sda1"), slaves.join("sda1")).unwrap();
        symlink(sys.join("devices/sdb/sdb1"), slaves.join("sdb1")).unwrap();
        symlink(sys.join("devices/virtual/md0"), sys.join("dev/block/9:0")).unwrap();
        symlink(sys.join("devices/virtual/loop0"), sys.join("dev/block/7:0")).unwrap();
        // A name that this machine cannot have, since the source is looked up in its own `/dev`.
        let btrfs = sys.join("class/block/no-such-disk2");
        symlink(sys.join("devices/sdb/sdb2"), btrfs).unwrap();

        let mount = |device: &str, source: &str, point: &str| Mount {
            device: device.into(),
            source: source.into(),
            point: point.into(),
            filesystem: "any".into(),
        };
        let mounts = vec![
            mount("0:38", "/dev/no-such-disk2", "/var/log"),
            mount("0:25", "tmpfs", "/tmp"),
            mount("9:0", "/dev/md0", "/home"),
            mount("0:38", "/dev/no-such-disk2", "/"),
            mount("7:0", "/dev/loop0", "/snap"),
        ];
        let volumes: Vec<_> = find_volumes(mounts, sys)
            .into_iter()
            .map(|(disks, mount)| (disks.join(" "), mount.point))
            .collect();
        let expected = [("sdb", "/"), ("sda sdb", "/home")];
        assert_eq!(volumes, expected.map(|(a, b)| (a.to_owned(), b.to_owned())));
    }

    #[test]
    fn measures_space() {
        let folder = tempfile::tempdir().unwrap();
        let space = read_space(folder.path().to_str().unwrap()).unwrap();
        assert!(space.used <= space.total && space.available <= space.total);
        assert_eq!(read_space("/no/such/place"), Err(FailureCause::Missing));
    }
}
