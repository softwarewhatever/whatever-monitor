//! Folders of other machines that are mounted on this one.

use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    time::Instant,
};

use monitor_core::{FailureCause, FailureLog, NetworkShare, Volume, VolumeSpace};

use super::probe::Probe;
use crate::disk::volumes;

/// Where GNOME puts what is opened in its file manager. Each folder in it is a share.
const GVFS: &str = "fuse.gvfsd-fuse";

#[derive(Default)]
pub(super) struct Shares {
    /// By mount point.
    spaces: HashMap<String, Probe<VolumeSpace>>,
    /// The names of the folders in it.
    gvfs: Probe<Vec<String>>,
}

impl Shares {
    /// `mounts` is what the kernel says is mounted.
    pub(super) fn sample(
        &mut self,
        now: Instant,
        mounts: &str,
        failures: &mut FailureLog,
    ) -> Vec<NetworkShare> {
        let mut shares = Vec::new();
        for mount in volumes::parse(mounts) {
            if mount.filesystem == GVFS {
                let folder = PathBuf::from(&mount.point);
                let names = self.gvfs.poll(now, move || list(&folder));
                let names = names.and_then(|names| {
                    failures.load("Folders opened in Files", mount.point.clone(), names)
                });
                let names = names.into_iter().flatten();
                shares.extend(names.filter_map(|name| describe_gvfs(&mount.point, &name)));
            } else if let Some(filesystem) = network_filesystem(&mount.filesystem) {
                shares.push(NetworkShare {
                    source: mount.source,
                    volume: Volume {
                        mount_point: mount.point,
                        filesystem: filesystem.to_owned(),
                        space: None,
                    },
                });
            }
        }
        shares.sort_by(|a, b| a.volume.mount_point.cmp(&b.volume.mount_point));
        // Mounted over itself, as systemd does with what it mounts on demand.
        shares.dedup_by(|a, b| a.volume.mount_point == b.volume.mount_point);
        let is_mounted = |point: &String| {
            let mut points = shares.iter().map(|share| &share.volume.mount_point);
            points.any(|other| other == point)
        };
        self.spaces.retain(|point, _| is_mounted(point));
        for share in &mut shares {
            let point = share.volume.mount_point.clone();
            let probe = self.spaces.entry(point.clone()).or_default();
            let path = point.clone();
            let space = probe.poll(now, move || volumes::read_space(&path));
            share.volume.space = space.and_then(|space| {
                let what = format!("Space of {}", share.source);
                failures.load(what, point, space)
            });
        }
        shares
    }
}

fn list(folder: &Path) -> Result<Vec<String>, FailureCause> {
    let names = fs::read_dir(folder)?.flatten();
    Ok(names
        .filter_map(|entry| entry.file_name().into_string().ok())
        .collect())
}

/// What people call it. `None` if it is not one that comes through the network.
fn network_filesystem(kind: &str) -> Option<&str> {
    match kind {
        "nfs" | "nfs4" => Some("NFS"),
        "cifs" | "smb3" => Some("SMB"),
        "fuse.sshfs" => Some("SSH"),
        "fuse.rclone" => Some("rclone"),
        "ceph" | "fuse.ceph" => Some("Ceph"),
        "fuse.glusterfs" => Some("GlusterFS"),
        "fuse.davfs" | "davfs" => Some("WebDAV"),
        "afs" => Some("AFS"),
        _ => None,
    }
}

/// From the name of its folder, such as "smb-share:server=nas,share=media". `None` for a phone or a
/// camera, which are there as well.
fn describe_gvfs(folder: &str, name: &str) -> Option<NetworkShare> {
    let (scheme, details) = name.split_once(':')?;
    let filesystem = match scheme {
        "smb-share" => "SMB",
        "sftp" => "SSH",
        "dav" | "davs" => "WebDAV",
        "nfs" => "NFS",
        "ftp" | "ftps" => "FTP",
        "google-drive" => "Google Drive",
        _ => return None,
    };
    let detail = |key: &str| {
        let mut details = details
            .split(',')
            .filter_map(|detail| detail.split_once('='));
        details.find(|(name, _)| *name == key).map(|(_, it)| it)
    };
    let host = detail("server").or_else(|| detail("host"))?;
    Some(NetworkShare {
        source: match detail("share") {
            Some(share) => format!("{host}/{share}"),
            None => host.to_owned(),
        },
        volume: Volume {
            mount_point: format!("{folder}/{name}"),
            filesystem: filesystem.to_owned(),
            space: None,
        },
    })
}

#[cfg(test)]
mod tests {
    use std::thread;

    use super::*;

    #[test]
    fn finds_what_is_mounted_from_other_machines() {
        let folder = tempfile::tempdir().unwrap();
        let gvfs = folder.path().join("gvfs");
        let nas = folder.path().join("nas");
        fs::create_dir_all(gvfs.join("smb-share:server=nas,share=media")).unwrap();
        fs::create_dir_all(gvfs.join("mtp:host=Phone")).unwrap();
        fs::create_dir_all(&nas).unwrap();
        let (gvfs, nas) = (gvfs.display(), nas.display());
        let mounts = format!(
            "1 0 0:38 / / rw - btrfs /dev/sda1 rw\n\
             2 1 0:50 / {nas} rw - autofs systemd-1 rw\n\
             3 1 0:51 / {nas} rw - nfs4 nas:/export rw\n\
             4 1 0:52 / /gone rw - fuse.sshfs me@host:/ rw\n\
             5 1 0:53 / {gvfs} rw - fuse.gvfsd-fuse gvfsd-fuse rw\n"
        );
        let mut shares = Shares::default();
        let now = Instant::now();
        // It takes a moment to get each answer, and the space is only asked for once it is found.
        let (found, failures) = loop {
            let mut failures = FailureLog::default();
            let found = shares.sample(now, &mounts, &mut failures);
            let known = found.iter().filter(|share| share.volume.space.is_some());
            if known.count() == 2 && !failures.failures().is_empty() {
                break (found, failures);
            }
            thread::yield_now();
        };
        let mut sources: Vec<_> = found
            .iter()
            .map(|share| (&*share.source, &*share.volume.filesystem))
            .collect();
        sources.sort_unstable();
        let expected = [
            ("me@host:/", "SSH"),
            ("nas/media", "SMB"),
            ("nas:/export", "NFS"),
        ];
        assert_eq!(sources, expected);
        assert_eq!(failures.failures()[0].what, "Space of me@host:/");

        assert_eq!(shares.sample(now, "", &mut FailureLog::default()), []);
        assert!(shares.spaces.is_empty(), "nobody asks for what is gone");
    }
}
