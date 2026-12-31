//! The colors of the desktop's own theme, for those desktops that have one.

mod cosmic;
mod folder_watch;
mod omarchy;

use std::{io, ops::ControlFlow, path::PathBuf};

use crate::xdg;
use folder_watch::FolderWatch;

/// Gives `on_change` the colors of the desktop's theme, now and whenever they change. They are TOML,
/// with the names that Omarchy has for them. Returns once `on_change` breaks, or with an error if
/// this desktop has no theme that is known here.
///
/// It sleeps between changes, so give it a thread of its own.
pub fn follow_desktop_theme(on_change: impl FnMut(String) -> ControlFlow<()>) -> io::Result<()> {
    // Not by its files: they stay when another desktop is used.
    if xdg::desktops().iter().any(|desktop| desktop == "cosmic") {
        cosmic::follow_theme(on_change)
    } else {
        omarchy::follow_theme(on_change)
    }
}

/// Gives `on_change` what `read` returns, now and whenever it is another after something changed in
/// one of the `folders`. While `read` returns `None`, the previous theme stays.
fn follow(
    folders: impl Fn() -> Vec<PathBuf>,
    read: impl Fn() -> Option<String>,
    mut on_change: impl FnMut(String) -> ControlFlow<()>,
) -> io::Result<()> {
    let mut changes = FolderWatch::new()?;
    let mut previous = None;
    loop {
        // Before the look, so that no change is missed. Each time, since a folder may be new.
        for folder in folders() {
            changes.add(&folder)?;
        }
        if let Some(theme) = read()
            && previous.as_ref() != Some(&theme)
        {
            previous = Some(theme.clone());
            if on_change(theme).is_break() {
                return Ok(());
            }
        }
        changes.wait()?;
    }
}

#[cfg(test)]
mod testing {
    use std::{
        sync::mpsc::{Receiver, channel},
        thread::{self, JoinHandle},
        time::Duration,
    };

    use super::*;

    /// Receives every theme that a function like [`follow`] gives, until one contains "last".
    pub struct Follower {
        themes: Receiver<String>,
        thread: JoinHandle<io::Result<()>>,
    }

    impl Follower {
        pub fn new(
            follow: impl FnOnce(&mut dyn FnMut(String) -> ControlFlow<()>) -> io::Result<()>
            + Send
            + 'static,
        ) -> Self {
            let (sender, themes) = channel();
            let thread = thread::spawn(move || {
                follow(&mut |theme| {
                    let is_last = theme.contains("last");
                    sender.send(theme).unwrap();
                    if is_last {
                        ControlFlow::Break(())
                    } else {
                        ControlFlow::Continue(())
                    }
                })
            });
            Self { themes, thread }
        }

        pub fn next(&self) -> String {
            self.themes.recv_timeout(Duration::from_secs(10)).unwrap()
        }

        pub fn finish(self) {
            self.thread.join().unwrap().unwrap();
        }
    }
}
