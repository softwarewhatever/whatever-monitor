//! What depends on where the app runs.
//!
//! The collectors that exist for several platforms. Each platform has its own crate with the same
//! names in it, and which one is used is decided here, when the app is compiled.

#[cfg(target_os = "linux")]
pub use monitor_linux::{NetworkCollector, TrafficHistoryCollector};
#[cfg(windows)]
pub use monitor_windows::{NetworkCollector, TrafficHistoryCollector};

use std::{
    env, fs,
    io::{self, BufRead, BufReader},
    ops::ControlFlow,
    path::PathBuf,
    process::{self, Stdio},
};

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

/// Gives `on_change` the colors of the desktop's theme, now and whenever they change. Returns at once
/// if the desktop has none that is known, and else sleeps, so give it a thread of its own.
pub fn follow_desktop_theme(
    mut on_change: impl FnMut(String) -> ControlFlow<()>,
) -> io::Result<()> {
    let Some(flatpak) = Flatpak::current() else {
        return monitor_linux::follow_desktop_theme(on_change);
    };
    // It ends when this app does.
    let mut agent = flatpak
        .agent()
        .arg("desktop-theme")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let output = agent.stdout.take().expect("it is piped");
    let result = read_themes(BufReader::new(output), &mut on_change);
    // Fails only if it has already ended.
    let _ = agent.kill();
    agent.wait()?;
    result
}

/// The agent prints a zero after each theme.
fn read_themes(
    mut output: impl BufRead,
    on_change: &mut impl FnMut(String) -> ControlFlow<()>,
) -> io::Result<()> {
    loop {
        let mut theme = Vec::new();
        output.read_until(0, &mut theme)?;
        // Without it the agent ended, maybe halfway.
        if theme.pop() != Some(0) {
            return Ok(());
        }
        if on_change(String::from_utf8_lossy(&theme).into_owned()).is_break() {
            return Ok(());
        }
    }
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
    fn takes_themes_apart() {
        let mut themes = Vec::new();
        let mut keep = |theme| {
            themes.push(theme);
            ControlFlow::Continue(())
        };
        read_themes(&b"a = 1\n\0b = 2\n\0c ="[..], &mut keep).unwrap();
        assert_eq!(themes, ["a = 1\n", "b = 2\n"]);
    }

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
