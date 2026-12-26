//! Where the processes of each app are. The desktop puts every app it opens in a control group of
//! its own, as a unit of systemd, and the kernel adds up what each group uses.

use std::{
    fs, io,
    os::unix::fs::MetadataExt,
    path::{Component, Path, PathBuf},
};

use monitor_core::FailureCause;

const ROOT: &str = "/sys/fs/cgroup";
/// The group for apps, next to those for the desktop itself and for background services.
const APPS: &str = "app.slice";

/// One start of an app, or one window of some terminals.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Unit {
    pub(super) folder: PathBuf,
    /// Such as "app-gnome-org.gnome.Nautilus-1234.scope".
    pub(super) name: String,
    pub(super) processes: Vec<u32>,
    /// What the kernel calls its groups: this one and those inside.
    pub(super) groups: Vec<u64>,
}

/// The folder with the units of this user's apps.
pub(super) fn apps_folder() -> PathBuf {
    // SAFETY: it only returns a number.
    let user = unsafe { libc::getuid() };
    Path::new(ROOT).join(format!(
        "user.slice/user-{user}.slice/user@{user}.service/{APPS}"
    ))
}

/// Every unit in `folder` that has processes.
pub(super) fn find(folder: &Path) -> Result<Vec<Unit>, FailureCause> {
    let mut units = Vec::new();
    for (folder, name) in subfolders(folder)? {
        if is_unit(&name) {
            units.extend(read(folder, name)?);
        } else {
            // A group of units.
            units.extend(find_if_there(&folder)?);
        }
    }
    Ok(units)
}

/// The unit of an app that a process is in, as it is now. `None` if it is in none, or has exited.
pub(super) fn of_process(pid: u32) -> Result<Option<Unit>, FailureCause> {
    let Some(text) = if_there(fs::read_to_string(format!("/proc/{pid}/cgroup")))? else {
        return Ok(None);
    };
    match folder_in(&text) {
        Some((folder, name)) => read(folder, name),
        None => Ok(None),
    }
}

/// The folder and name of the unit in the contents of a `/proc/[pid]/cgroup`.
fn folder_in(text: &str) -> Option<(PathBuf, String)> {
    let path = text.lines().find_map(|line| line.strip_prefix("0::/"))?;
    let mut folder = PathBuf::from(ROOT);
    let mut is_app = false;
    for part in Path::new(path).components() {
        let Component::Normal(part) = part else {
            return None;
        };
        folder.push(part);
        let name = part.to_str()?;
        if is_app && is_unit(name) {
            return Some((folder, name.to_owned()));
        }
        is_app |= name == APPS;
    }
    None
}

fn is_unit(name: &str) -> bool {
    name.ends_with(".scope") || name.ends_with(".service")
}

fn find_if_there(folder: &Path) -> Result<Vec<Unit>, FailureCause> {
    match find(folder) {
        Err(FailureCause::Missing) => Ok(Vec::new()),
        result => result,
    }
}

/// `None` if it has no processes or no longer exists.
fn read(folder: PathBuf, name: String) -> Result<Option<Unit>, FailureCause> {
    let mut unit = Unit {
        folder: folder.clone(),
        name,
        processes: Vec::new(),
        groups: Vec::new(),
    };
    let mut folders = vec![folder];
    while let Some(folder) = folders.pop() {
        let Some(processes) = if_there(fs::read_to_string(folder.join("cgroup.procs")))? else {
            continue;
        };
        let Some(metadata) = if_there(fs::metadata(&folder))? else {
            continue;
        };
        unit.groups.push(metadata.ino());
        let processes = processes
            .lines()
            .filter_map(|line| line.parse::<u32>().ok());
        unit.processes.extend(processes);
        match subfolders(&folder) {
            Ok(inner) => folders.extend(inner.into_iter().map(|(folder, _)| folder)),
            Err(FailureCause::Missing) => {}
            Err(cause) => return Err(cause),
        }
    }
    Ok((!unit.processes.is_empty()).then_some(unit))
}

fn subfolders(folder: &Path) -> Result<Vec<(PathBuf, String)>, FailureCause> {
    let folders = fs::read_dir(folder)?.flatten().filter_map(|entry| {
        if !entry.file_type().ok()?.is_dir() {
            return None;
        }
        Some((entry.path(), entry.file_name().into_string().ok()?))
    });
    Ok(folders.collect())
}

/// `None` if the group or process went away, even while reading, which is routine.
pub(super) fn if_there<T>(result: io::Result<T>) -> Result<Option<T>, FailureCause> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(error)
            if error.kind() == io::ErrorKind::NotFound
                || matches!(error.raw_os_error(), Some(libc::ENODEV | libc::ESRCH)) =>
        {
            Ok(None)
        }
        Err(error) => Err(error.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sysfs::testing::write;

    #[test]
    fn finds_units_with_all_their_processes() {
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path();
        write(
            root,
            &[
                ("app-a-1.scope/cgroup.procs", "10\n11\n"),
                ("app-a-1.scope/inner/cgroup.procs", "12\n"),
                ("b.service/cgroup.procs", "20\n"),
                ("empty.service/cgroup.procs", ""),
                ("group.slice/cgroup.procs", ""),
                ("group.slice/c.service/cgroup.procs", "30\n"),
                ("cgroup.procs", "99\n"),
            ],
        );
        let mut units = find(root).unwrap();
        units.sort_by(|a, b| a.name.cmp(&b.name));
        let found: Vec<_> = units
            .iter()
            .map(|unit| {
                (
                    unit.name.as_str(),
                    unit.processes.clone(),
                    unit.groups.len(),
                )
            })
            .collect();
        assert_eq!(
            found,
            [
                ("app-a-1.scope", vec![10, 11, 12], 2),
                ("b.service", vec![20], 1),
                ("c.service", vec![30], 1),
            ]
        );
        assert_eq!(find(&root.join("none")), Err(FailureCause::Missing));
    }

    #[test]
    fn finds_the_unit_a_process_is_in() {
        let app = "0::/user.slice/user-1.slice/user@1.service/app.slice/x.slice/app-a-1.scope/in\n";
        let (folder, name) = folder_in(app).unwrap();
        assert_eq!(name, "app-a-1.scope");
        assert!(folder.starts_with(ROOT) && folder.ends_with("app.slice/x.slice/app-a-1.scope"));
        for other in [
            "0::/user.slice/user-1.slice/user@1.service/session.slice/shell.service\n",
            "0::/\n",
            "0::/app.slice/../../a.scope\n",
            "1:cpu:/app.slice/a.scope\n",
        ] {
            assert_eq!(folder_in(other), None, "{other}");
        }
    }
}
