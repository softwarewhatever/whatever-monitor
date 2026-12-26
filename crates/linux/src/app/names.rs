//! Which app a unit belongs to. The name of the unit has the app's ID somewhere, and the desktop
//! entry with that ID has the name that people know.

use std::{
    env, fs, io,
    path::{Path, PathBuf},
    sync::Arc,
};

use monitor_core::FailureLog;

use crate::sysfs;

/// What can open an app and puts its own name before the app's.
const LAUNCHERS: [&str; 5] = ["gnome", "flatpak", "KDE", "kde", "dbus"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Identity {
    pub(super) id: Arc<str>,
    pub(super) name: Arc<str>,
}

impl Identity {
    fn new(id: &str, name: &str) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
        }
    }
}

/// The desktop entries of this machine.
#[derive(Default)]
pub(super) struct DesktopEntries(Vec<Entry>);

struct Entry {
    id: String,
    path: PathBuf,
    /// Something that runs since login, and not an app that people open.
    autostart: bool,
}

impl DesktopEntries {
    pub(super) fn load(failures: &mut FailureLog) -> Self {
        let mut entries = Self::default();
        for folder in data_folders() {
            entries.add(&folder.join("applications"), "", false, failures);
        }
        for folder in config_folders() {
            entries.add(&folder.join("autostart"), "", true, failures);
        }
        entries
    }

    /// The ID of an entry in a folder inside has the name of that folder first.
    fn add(&mut self, folder: &Path, prefix: &str, autostart: bool, failures: &mut FailureLog) {
        let files = match fs::read_dir(folder) {
            Ok(files) => files,
            // Most of the places to look in do not exist.
            Err(error) if error.kind() == io::ErrorKind::NotFound => return,
            Err(error) => {
                let source = folder.display().to_string();
                return failures.add("Names of apps", source, error.into());
            }
        };
        for file in files.flatten() {
            let Ok(name) = file.file_name().into_string() else {
                continue;
            };
            if let Some(id) = name.strip_suffix(".desktop") {
                self.0.push(Entry {
                    id: format!("{prefix}{id}"),
                    path: file.path(),
                    autostart,
                });
            } else if file.file_type().is_ok_and(|kind| kind.is_dir()) {
                let prefix = format!("{prefix}{name}-");
                self.add(&file.path(), &prefix, autostart, failures);
            }
        }
    }

    /// The app that the unit called `unit` belongs to. `None` if it is not an app, but one of the
    /// many services that run in the background.
    pub(super) fn identify(&self, unit: &str, failures: &mut FailureLog) -> Option<Identity> {
        let unit = UnitName::parse(unit)?;
        let found = unit
            .ids()
            .into_iter()
            .find_map(|id| self.0.iter().find(|entry| entry.id == id))
            .or_else(|| self.find_loosely(&unit));
        match found {
            Some(entry) => {
                let source = entry.path.display().to_string();
                let text = sysfs::read(&entry.path);
                let what = format!("Name of {}", entry.id);
                let Some(text) = failures.load(what, source, text) else {
                    return Some(Identity::new(&entry.id, &entry.id));
                };
                let details = parse_entry(&text);
                let is_shown = !entry.autostart && !details.hidden;
                is_shown.then(|| Identity::new(&entry.id, details.name.unwrap_or(&entry.id)))
            }
            None => unit.without_entry(),
        }
    }

    /// Finds "org.gnome.Ptyxis" for what calls itself "ptyxis".
    fn find_loosely(&self, unit: &UnitName) -> Option<&Entry> {
        if !unit.is_scope {
            return None;
        }
        let first = unit.parts.first().filter(|part| !is_launcher(part));
        unit.ids().into_iter().chain(first.cloned()).find_map(|id| {
            self.0
                .iter()
                .filter(|entry| !entry.autostart)
                .find(|entry| {
                    let last = entry.id.rsplit('.').next().unwrap_or_default();
                    last.eq_ignore_ascii_case(&id)
                })
        })
    }
}

fn is_launcher(name: &str) -> bool {
    LAUNCHERS.contains(&name)
}

/// A unit's name without what differs each time the app starts.
struct UnitName {
    /// Started by an app or a launcher, and not by systemd itself.
    is_scope: bool,
    /// Named the way systemd asks of apps: "app-[launcher]-[ID]-[number].scope".
    is_app: bool,
    /// What the dashes separate. A dash inside of an ID should be escaped, but not every launcher
    /// does so.
    parts: Vec<String>,
}

impl UnitName {
    fn parse(unit: &str) -> Option<Self> {
        let scope = unit.strip_suffix(".scope");
        let name = scope.or_else(|| unit.strip_suffix(".service"))?;
        let name = name.split('@').next()?;
        let mut parts: Vec<&str> = name.split('-').collect();
        let is_app = parts.first() == Some(&"app");
        if is_app {
            parts.remove(0);
        } else if parts.first() == Some(&"dbus") && parts.len() > 2 {
            // The address of whoever asked for it.
            parts.drain(..2);
        }
        if scope.is_some() {
            strip_instance(&mut parts, is_app);
        }
        Some(Self {
            is_scope: scope.is_some(),
            is_app,
            parts: parts.into_iter().map(unescape).collect(),
        })
    }

    /// What may be the app's ID, likeliest first.
    fn ids(&self) -> Vec<String> {
        let whole = self.parts.join("-");
        // "snap.firefox.firefox" is for "firefox_firefox".
        let snap = whole
            .strip_prefix("snap.")
            .map(|id| id.replacen('.', "_", 1));
        let without_launcher = self.parts.get(1..).filter(|parts| !parts.is_empty());
        let without_launcher = without_launcher.map(|parts| parts.join("-"));
        [Some(whole), without_launcher, snap]
            .into_iter()
            .flatten()
            .collect()
    }

    fn without_entry(&self) -> Option<Identity> {
        // What the terminals that are made with GNOME's library all use for their tabs.
        if self.is_scope && self.parts.first().is_some_and(|part| part == "vte") {
            return Some(Identity::new("vte-spawn", "Terminal"));
        }
        if !self.is_scope || !self.is_app {
            return None;
        }
        let has_launcher = self.parts.len() > 1 && is_launcher(&self.parts[0]);
        let id = self.parts[usize::from(has_launcher)..].join("-");
        (!id.is_empty()).then(|| Identity::new(&id, &id))
    }
}

/// Removes the numbers or the UUID at the end.
fn strip_instance(parts: &mut Vec<&str>, is_app: bool) {
    const UUID: [usize; 5] = [8, 4, 4, 4, 12];
    let is_hex = |part: &str| part.bytes().all(|byte| byte.is_ascii_hexdigit());
    if let Some(start) = parts
        .len()
        .checked_sub(UUID.len())
        .filter(|start| *start > 0)
    {
        let end = &parts[start..];
        if end
            .iter()
            .zip(UUID)
            .all(|(part, length)| part.len() == length && is_hex(part))
        {
            parts.truncate(start);
            return;
        }
    }
    let is_number = |part: &str| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit());
    while parts.len() > 1 && parts.last().is_some_and(|part| is_number(part)) {
        parts.pop();
        // An app's ID may end in a number of its own.
        if is_app {
            break;
        }
    }
}

/// Undoes the escaping of systemd, such as `\x2d` for a dash.
fn unescape(text: &str) -> String {
    let mut parts = text.split("\\x");
    let mut bytes = parts.next().unwrap_or_default().as_bytes().to_vec();
    for part in parts {
        let code = part
            .get(..2)
            .and_then(|code| u8::from_str_radix(code, 16).ok());
        match code {
            Some(byte) => {
                bytes.push(byte);
                bytes.extend_from_slice(&part.as_bytes()[2..]);
            }
            None => {
                bytes.extend_from_slice(b"\\x");
                bytes.extend_from_slice(part.as_bytes());
            }
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

#[derive(Debug, Default, PartialEq, Eq)]
struct EntryDetails<'a> {
    name: Option<&'a str>,
    hidden: bool,
}

fn parse_entry(text: &str) -> EntryDetails<'_> {
    let mut details = EntryDetails::default();
    let lines = text
        .lines()
        .skip_while(|line| line.trim() != "[Desktop Entry]")
        .skip(1)
        // Other sections have names too, for the actions in its menu.
        .take_while(|line| !line.starts_with('['));
    for line in lines {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        match (key.trim(), value.trim()) {
            ("Name", name) if !name.is_empty() => details.name = Some(name),
            ("NoDisplay" | "Hidden", "true") => details.hidden = true,
            _ => {}
        }
    }
    details
}

/// Where the XDG specification says, and where Flatpak puts them even if the variables lack it.
fn data_folders() -> Vec<PathBuf> {
    let user = user_folder("XDG_DATA_HOME", ".local/share");
    let flatpak = user.as_ref().map(|user| user.join("flatpak/exports/share"));
    let mut folders: Vec<_> = user.into_iter().chain(flatpak).collect();
    folders.extend(system_folders(
        "XDG_DATA_DIRS",
        "/usr/local/share:/usr/share",
    ));
    folders.push("/var/lib/flatpak/exports/share".into());
    folders.push("/var/lib/snapd/desktop".into());
    without_repeats(folders)
}

fn config_folders() -> Vec<PathBuf> {
    let user = user_folder("XDG_CONFIG_HOME", ".config").into_iter();
    without_repeats(
        user.chain(system_folders("XDG_CONFIG_DIRS", "/etc/xdg"))
            .collect(),
    )
}

fn user_folder(variable: &str, default: &str) -> Option<PathBuf> {
    let absolute = |name| {
        env::var_os(name)
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
    };
    absolute(variable).or_else(|| Some(absolute("HOME")?.join(default)))
}

fn system_folders(variable: &str, default: &str) -> Vec<PathBuf> {
    let folders = env::var_os(variable).filter(|folders| !folders.is_empty());
    env::split_paths(&folders.unwrap_or_else(|| default.into())).collect()
}

fn without_repeats(folders: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut unique: Vec<PathBuf> = Vec::new();
    for folder in folders {
        // Also equal if only one ends in a slash.
        if !unique.contains(&folder) {
            unique.push(folder);
        }
    }
    unique
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sysfs::testing::write;

    #[test]
    fn identifies_the_app_of_each_unit() {
        let folder = tempfile::tempdir().unwrap();
        let named = |name: &str| format!("[Desktop Entry]\nName={name}\n");
        let files = [
            ("org.gnome.Ptyxis", "Ptyxis"),
            ("com.mitchellh.ghostty", "Ghostty"),
            ("com.google.Chrome", "Chrome"),
            ("com.microsoft.VSCode", "VS Code"),
            ("kitty", "kitty"),
            ("win11-clipboard-history", "Clipboard"),
            ("io.github.lgse.Strata", "Strata"),
            ("firefox_firefox", "Firefox"),
            ("folder/inside", "Inside"),
        ]
        .map(|(id, name)| (format!("apps/{id}.desktop"), named(name)));
        let files: Vec<_> = files.iter().map(|(id, text)| (&**id, &**text)).collect();
        write(folder.path(), &files);
        let hidden = "[Desktop Entry]\nName=Handler\nNoDisplay=true\n";
        write(
            folder.path(),
            &[
                ("apps/hidden.desktop", hidden),
                ("start/org.gnome.Notify.desktop", &named("Notify")),
            ],
        );
        let mut failures = FailureLog::default();
        let mut entries = DesktopEntries::default();
        entries.add(&folder.path().join("apps"), "", false, &mut failures);
        entries.add(&folder.path().join("start"), "", true, &mut failures);
        entries.add(&folder.path().join("nowhere"), "", true, &mut failures);

        for (unit, expected) in [
            (
                "app-flatpak-com.google.Chrome-1624230838.scope",
                Some("Chrome"),
            ),
            (
                "app-gnome-com.microsoft.VSCode-180759.scope",
                Some("VS Code"),
            ),
            ("app-com.microsoft.VSCode-180759.scope", Some("VS Code")),
            ("app-com.mitchellh.ghostty.service", Some("Ghostty")),
            ("app-com.google.Chrome@autostart.service", Some("Chrome")),
            (
                r"app-gnome-win11\x2dclipboard\x2dhistory-4890.scope",
                Some("Clipboard"),
            ),
            (
                "app-gnome-win11-clipboard-history-4890.scope",
                Some("Clipboard"),
            ),
            ("app-gnome-folder-inside-1.scope", Some("Inside")),
            // Not by its ID.
            ("app-gnome-strata-1017057.scope", Some("Strata")),
            (
                "app-ghostty-surface-transient-2055641.scope",
                Some("Ghostty"),
            ),
            ("kitty-1017247-0.scope", Some("kitty")),
            (
                "ptyxis-spawn-fbe54a75-4f39-40cd-b293-cdae2a8116db.scope",
                Some("Ptyxis"),
            ),
            ("dbus-:1.2-org.gnome.Ptyxis@0.service", Some("Ptyxis")),
            (
                "snap.firefox.firefox-fbe54a75-4f39-40cd-b293-cdae2a8116db.scope",
                Some("Firefox"),
            ),
            // Apps without an entry.
            (r"app-gnome-my\x2dscript-12.scope", Some("my-script")),
            ("app-something-12.scope", Some("something")),
            (
                "vte-spawn-fbe54a75-4f39-40cd-b293-cdae2a8116db.scope",
                Some("Terminal"),
            ),
            // Not apps.
            ("app-gnome-org.gnome.Notify-4875.scope", None),
            ("app-gnome-hidden-1.scope", None),
            ("strata.service", None),
            ("dconf.service", None),
            ("app-org.gnome.Unknown@autostart.service", None),
            ("run-r12ab.scope", None),
            ("dbus.socket", None),
        ] {
            let app = entries.identify(unit, &mut failures);
            assert_eq!(app.as_ref().map(|app| &*app.name), expected, "{unit}");
        }
        assert_eq!(failures, FailureLog::default());
    }

    #[test]
    fn reads_only_the_main_section_of_an_entry() {
        let text = "# Comment\n[Desktop Entry]\nName[pt]=Ficheiros\nName = Files\nExec=files\n\
                    [Desktop Action new]\nName=New window\nNoDisplay=true\n";
        let expected = EntryDetails {
            name: Some("Files"),
            hidden: false,
        };
        assert_eq!(parse_entry(text), expected);
        assert_eq!(parse_entry("nonsense"), EntryDetails::default());
    }

    #[test]
    fn undoes_the_escaping_of_systemd() {
        assert_eq!(unescape(r"a\x2db\x2d"), "a-b-");
        assert_eq!(unescape(r"caf\xc3\xa9"), "café");
        assert_eq!(unescape(r"odd\xzz\x"), r"odd\xzz\x");
    }
}
