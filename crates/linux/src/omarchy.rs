use std::{
    env,
    ffi::CString,
    fs::{self, File},
    io::{self, Read},
    ops::ControlFlow,
    os::{
        fd::{FromRawFd, OwnedFd},
        unix::ffi::OsStrExt,
    },
    path::{Path, PathBuf},
};

/// Where Omarchy keeps the current theme, in the home folder. Older versions had it with the config.
const FOLDERS: [&str; 2] = [".local/state/omarchy/current", ".config/omarchy/current"];
/// Inside of that. Changing the theme replaces the whole `theme` folder.
const COLORS: &str = "theme/colors.toml";

/// Gives `on_change` the colors of the current Omarchy theme, as the TOML that Omarchy has them in,
/// now and whenever they change. Returns once `on_change` breaks, or with an error if this desktop is
/// not Omarchy.
///
/// It sleeps between changes, so give it a thread of its own.
pub fn follow_omarchy_theme(on_change: impl FnMut(String) -> ControlFlow<()>) -> io::Result<()> {
    let home = env::var_os("HOME")
        .map(PathBuf::from)
        .ok_or(io::ErrorKind::NotFound)?;
    let folder = FOLDERS
        .map(|folder| home.join(folder))
        .into_iter()
        .find(|folder| folder.is_dir())
        .ok_or(io::ErrorKind::NotFound)?;
    follow(&folder, on_change)
}

fn follow(folder: &Path, mut on_change: impl FnMut(String) -> ControlFlow<()>) -> io::Result<()> {
    // Before the first look, so that no change is missed.
    let mut changes = watch(folder)?;
    let mut previous = None;
    // The names of what changed do not matter, only that something did.
    let mut events = [0; 4096];
    loop {
        // While the theme is being replaced there is none. Another change follows then.
        if let Ok(colors) = fs::read_to_string(folder.join(COLORS))
            && previous.as_ref() != Some(&colors)
        {
            previous = Some(colors.clone());
            if on_change(colors).is_break() {
                return Ok(());
            }
        }
        match changes.read(&mut events) {
            Err(error) if error.kind() != io::ErrorKind::Interrupted => return Err(error),
            _ => {}
        }
    }
}

/// A file with something to read whenever anything directly in `folder` was written or replaced.
fn watch(folder: &Path) -> io::Result<File> {
    let path = CString::new(folder.as_os_str().as_bytes())?;
    // SAFETY: it takes no pointers.
    let fd = unsafe { libc::inotify_init1(libc::IN_CLOEXEC) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the descriptor was just opened, and nothing else owns it.
    let inotify = unsafe { OwnedFd::from_raw_fd(fd) };
    let events = libc::IN_CREATE | libc::IN_MOVED_TO | libc::IN_CLOSE_WRITE;
    // SAFETY: `path` ends with a zero and outlives the call.
    if unsafe { libc::inotify_add_watch(fd, path.as_ptr(), events) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(inotify.into())
}

#[cfg(test)]
mod tests {
    use std::{sync::mpsc::channel, thread, time::Duration};

    use super::*;

    #[test]
    fn follows_a_theme_that_is_replaced() {
        let folder = tempfile::tempdir().unwrap();
        let current = folder.path().to_owned();
        // As `omarchy theme set` does it.
        let set = |colors: &str| {
            let next = current.join("next-theme");
            fs::create_dir(&next).unwrap();
            fs::write(next.join("colors.toml"), colors).unwrap();
            let theme = current.join("theme");
            let _ = fs::remove_dir_all(&theme);
            fs::rename(next, theme).unwrap();
            fs::write(current.join("theme.name"), "x").unwrap();
        };
        set("first");

        let (sender, received) = channel();
        let watched = current.clone();
        let follower = thread::spawn(move || {
            follow(&watched, |colors| {
                let is_last = colors == "last";
                sender.send(colors).unwrap();
                if is_last {
                    ControlFlow::Break(())
                } else {
                    ControlFlow::Continue(())
                }
            })
        });
        let next = || received.recv_timeout(Duration::from_secs(10)).unwrap();
        assert_eq!(next(), "first");
        set("first");
        set("second");
        assert_eq!(next(), "second", "the same colors again are no change");
        set("last");
        assert_eq!(next(), "last");
        follower.join().unwrap().unwrap();
    }

    #[test]
    fn a_missing_folder_is_an_error() {
        let folder = tempfile::tempdir().unwrap();
        let result = follow(
            &folder.path().join("missing"),
            |_| ControlFlow::Continue(()),
        );
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::NotFound);
    }
}
