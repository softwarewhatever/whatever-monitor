use std::{
    env, fs, io,
    ops::ControlFlow,
    path::{Path, PathBuf},
};

/// Where Omarchy keeps the current theme, in the home folder. Older versions had it with the config.
const FOLDERS: [&str; 2] = [".local/state/omarchy/current", ".config/omarchy/current"];
/// Inside of that. Changing the theme replaces the whole `theme` folder.
const COLORS: &str = "theme/colors.toml";

pub fn follow_theme(on_change: impl FnMut(String) -> ControlFlow<()>) -> io::Result<()> {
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

fn follow(folder: &Path, on_change: impl FnMut(String) -> ControlFlow<()>) -> io::Result<()> {
    super::follow(
        || vec![folder.to_owned()],
        // While the theme is being replaced there is none. Another change follows then.
        || fs::read_to_string(folder.join(COLORS)).ok(),
        on_change,
    )
}

#[cfg(test)]
mod tests {
    use super::{super::testing::Follower, *};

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

        let watched = current.clone();
        let follower = Follower::new(move |on_change| follow(&watched, on_change));
        assert_eq!(follower.next(), "first");
        set("first");
        set("second");
        assert_eq!(
            follower.next(),
            "second",
            "the same colors again are no change"
        );
        set("last");
        assert_eq!(follower.next(), "last");
        follower.finish();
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
