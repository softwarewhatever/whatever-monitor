//! What the user can do to have a traffic history.

use std::{fs, path::Path};

use monitor_core::KeeperStatus;

const START: &str = "sudo systemctl enable --now vnstat";

/// The commands that make vnStat count, for this distribution. Empty if they are not known.
pub(super) fn commands(status: KeeperStatus) -> Vec<String> {
    let start = Path::new("/run/systemd/system").exists().then_some(START);
    let commands = match status {
        KeeperStatus::Running => return Vec::new(),
        KeeperStatus::Stopped => [None, start],
        KeeperStatus::NotInstalled => {
            // Without it there is no telling, and so no command.
            let release = fs::read_to_string("/etc/os-release").unwrap_or_default();
            let install = InstallCommandAdapter {
                os_release: &release,
                is_image: Path::new("/run/ostree-booted").exists(),
            }
            .command();
            // To start what cannot be installed is of no help.
            [install, install.and(start)]
        }
    };
    commands.into_iter().flatten().map(str::to_owned).collect()
}

/// The command that installs vnStat, which depends on the distribution.
struct InstallCommandAdapter<'a> {
    /// The file of that name, where the distribution says what it is and what it is like.
    os_release: &'a str,
    /// Whether the system is an image, which is not changed like the others.
    is_image: bool,
}

impl InstallCommandAdapter<'_> {
    fn command(&self) -> Option<&'static str> {
        if self.is_image {
            return Some("sudo rpm-ostree install --apply-live vnstat");
        }
        let names = ["ID", "ID_LIKE"].into_iter().flat_map(|key| {
            let mut lines = self.os_release.lines();
            let value = lines.find_map(|line| line.strip_prefix(key)?.strip_prefix('='));
            value.unwrap_or_default().trim_matches('"').split(' ')
        });
        for name in names {
            return Some(match name {
                "fedora" => "sudo dnf install vnstat",
                "debian" | "ubuntu" => "sudo apt install vnstat",
                "arch" => "sudo pacman -S vnstat",
                "suse" | "opensuse" => "sudo zypper install vnstat",
                // They are like Fedora, but need another repository first.
                "rhel" | "centos" => return None,
                _ => continue,
            });
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_distribution_installs_in_its_own_way() {
        let command = |os_release| {
            InstallCommandAdapter {
                os_release,
                is_image: false,
            }
            .command()
        };
        let fedora = "NAME=\"Fedora Linux\"\nVERSION_ID=45\nID=fedora\n";
        assert_eq!(command(fedora), Some("sudo dnf install vnstat"));
        let mint = "ID=linuxmint\nID_LIKE=\"ubuntu debian\"\n";
        assert_eq!(command(mint), Some("sudo apt install vnstat"));
        let suse = "ID=\"opensuse-tumbleweed\"\nID_LIKE=\"opensuse suse\"\n";
        assert_eq!(command(suse), Some("sudo zypper install vnstat"));
        let rocky = "ID=\"rocky\"\nID_LIKE=\"rhel centos fedora\"\n";
        assert_eq!(command(rocky), None);
        assert_eq!(command("ID=nixos\n"), None);
        assert_eq!(command(""), None);
        let image = InstallCommandAdapter {
            os_release: fedora,
            is_image: true,
        };
        assert!(image.command().unwrap().contains("rpm-ostree"));
    }

    #[test]
    fn there_is_nothing_to_do_once_it_runs() {
        assert!(commands(KeeperStatus::Running).is_empty());
    }
}
