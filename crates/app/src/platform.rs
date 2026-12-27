//! What depends on where the app runs.
//!
//! The collectors that exist for several platforms. Each platform has its own crate with the same
//! names in it, and which one is used is decided here, when the app is compiled.

#[cfg(target_os = "linux")]
pub use monitor_linux::{NetworkCollector, TrafficHistoryCollector};
#[cfg(windows)]
pub use monitor_windows::{NetworkCollector, TrafficHistoryCollector};

use std::{env, fs, path::PathBuf, process};

use monitor_remote::Flatpak;

/// The PID of this app, as the processes of this machine are listed. `None` if it is not known: in a
/// sandbox, the app only knows the one it has in there.
pub fn own_pid() -> Option<u32> {
    Flatpak::current().is_none().then(process::id)
}

/// The picture behind the desktop. In a sandbox, it is a copy of it.
///
/// Runs programs and reads files, so do not call it on the UI thread.
pub fn wallpaper() -> Option<PathBuf> {
    let Some(flatpak) = Flatpak::current() else {
        return monitor_linux::wallpaper();
    };
    let output = flatpak.agent().arg("wallpaper").output().ok()?;
    if !output.status.success() {
        log::warn!("{}", String::from_utf8_lossy(&output.stderr).trim());
        return None;
    }
    let (name, picture) = split_wallpaper(&output.stdout)?;
    let folder = env::temp_dir().join("wallpaper");
    fs::create_dir_all(&folder).ok()?;
    let copy = folder.join(name);
    fs::write(&copy, picture).ok()?;
    Some(copy)
}

/// The agent prints the name of the file, a zero, and what is in it.
fn split_wallpaper(output: &[u8]) -> Option<(&str, &[u8])> {
    let end = output.iter().position(|byte| *byte == 0)?;
    let name = str::from_utf8(&output[..end]).ok()?;
    let is_name = !name.is_empty() && !name.contains('/') && name != "..";
    is_name.then_some((name, &output[end + 1..]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn takes_a_wallpaper_apart() {
        let split = |output| split_wallpaper(output);
        assert_eq!(
            split(b"a b.png\0\x01\0\x02"),
            Some(("a b.png", &b"\x01\0\x02"[..]))
        );
        assert_eq!(split(b"no end"), None);
        assert_eq!(split(b"../../x\0data"), None);
        assert_eq!(split(b"\0data"), None);
    }
}
