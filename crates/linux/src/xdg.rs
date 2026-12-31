//! Where a desktop keeps its files, and which desktop it is.

use std::{env, path::PathBuf};

/// The desktops that this one says it is, in lowercase. Derivatives list themselves first, like
/// "ubuntu:GNOME".
pub fn desktops() -> Vec<String> {
    let desktops = env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
    desktops.split(':').map(str::to_ascii_lowercase).collect()
}

pub fn config_folder() -> Option<PathBuf> {
    folder("XDG_CONFIG_HOME", ".config")
}

pub fn state_folder() -> Option<PathBuf> {
    folder("XDG_STATE_HOME", ".local/state")
}

/// What the system comes with, the most important first.
pub fn data_folders() -> Vec<PathBuf> {
    let folders = env::var_os("XDG_DATA_DIRS")
        .filter(|folders| !folders.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    env::split_paths(&folders)
        .filter(|folder| folder.is_absolute())
        .collect()
}

fn folder(variable: &str, in_home: &str) -> Option<PathBuf> {
    env::var_os(variable)
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| Some(PathBuf::from(env::var_os("HOME")?).join(in_home)))
}
