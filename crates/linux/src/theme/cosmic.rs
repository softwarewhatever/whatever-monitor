use std::{fs, io, ops::ControlFlow, path::PathBuf};

use serde::{Deserialize, de::DeserializeOwned};

use crate::xdg;

const MODE: &str = "com.system76.CosmicTheme.Mode/v1";
/// Other versions have the colors in another notation. A theme in one of those is not offered.
const DARK: &str = "com.system76.CosmicTheme.Dark/v2";
const LIGHT: &str = "com.system76.CosmicTheme.Light/v2";

/// The settings of COSMIC. Each has a file of its own, with RON in it.
struct Settings {
    /// What the user changed.
    own: PathBuf,
    /// What applies to the rest.
    defaults: Vec<PathBuf>,
}

/// What the app takes from a theme, which has far more in it.
#[derive(Deserialize)]
struct Container {
    base: String,
    on: String,
}

#[derive(Deserialize)]
struct Component {
    base: String,
}

#[derive(Deserialize)]
struct NamedColors {
    accent_yellow: String,
    accent_purple: String,
}

pub fn follow_theme(on_change: impl FnMut(String) -> ControlFlow<()>) -> io::Result<()> {
    let settings = Settings {
        own: xdg::config_folder()
            .ok_or(io::ErrorKind::NotFound)?
            .join("cosmic"),
        defaults: xdg::data_folders()
            .into_iter()
            .map(|folder| folder.join("cosmic"))
            .collect(),
    };
    settings.follow_theme(on_change)
}

impl Settings {
    fn follow_theme(&self, on_change: impl FnMut(String) -> ControlFlow<()>) -> io::Result<()> {
        if self.theme().is_none() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "COSMIC has no theme in a version that is known",
            ));
        }
        super::follow(|| self.folders(), || self.theme(), on_change)
    }

    /// Where a change of the theme shows. A folder that does not exist yet is created in the one
    /// that is returned for it.
    fn folders(&self) -> Vec<PathBuf> {
        [MODE, DARK, LIGHT]
            .iter()
            .filter_map(|folder| {
                let folder = self.own.join(folder);
                let existing = folder.ancestors().find(|folder| folder.is_dir())?;
                Some(existing.to_owned())
            })
            .collect()
    }

    /// The colors of the current theme, by the names that Omarchy has for them. `None` without those
    /// that everything else depends on.
    fn theme(&self) -> Option<String> {
        let is_dark = self.get(MODE, "is_dark").unwrap_or(true);
        let theme = if is_dark { DARK } else { LIGHT };
        let base = |key| self.get::<Component>(theme, key).map(|color| color.base);

        let background: Container = self.get(theme, "background")?;
        // Some accents are hard to see on a dark background, and have a variant for text. On a light
        // one that variant is black, which is no accent.
        let accent = is_dark
            .then(|| self.get::<Option<String>>(theme, "accent_text"))
            .flatten()
            .flatten()
            .or_else(|| base("accent"))?;
        let named: Option<NamedColors> = self.get(theme, "palette");
        // Not `warning`, which can be an orange that is hardly another color than `destructive`.
        let (yellow, purple) = named
            .map(|named| (named.accent_yellow, named.accent_purple))
            .unzip();

        let required = [
            ("background", background.base),
            ("foreground", background.on),
            ("accent", accent),
        ];
        let optional = [
            ("red", base("destructive")),
            ("green", base("success")),
            ("yellow", yellow),
            ("magenta", purple),
        ];
        let mut colors = String::new();
        for (name, color) in required {
            colors += &line(name, &color)?;
        }
        for (name, color) in optional {
            colors += &color
                .and_then(|color| line(name, &color))
                .unwrap_or_default();
        }
        Some(colors)
    }

    fn get<T: DeserializeOwned>(&self, folder: &str, key: &str) -> Option<T> {
        let text = [&self.own]
            .into_iter()
            .chain(&self.defaults)
            .find_map(|settings| fs::read_to_string(settings.join(folder).join(key)).ok())?;
        ron::from_str(&text).ok()
    }
}

/// COSMIC has its colors as `#RRGGBBAA`. Those that are used here are opaque.
fn line(name: &str, color: &str) -> Option<String> {
    let digits = color.strip_prefix('#')?;
    let is_color =
        matches!(digits.len(), 6 | 8) && digits.bytes().all(|digit| digit.is_ascii_hexdigit());
    is_color.then(|| format!("{name} = \"#{}\"\n", &digits[..6]))
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{super::testing::Follower, *};

    /// As COSMIC writes it, shortened.
    fn write_theme(cosmic: &Path, folder: &str, background: &str, accent_text: &str) {
        let set = |key: &str, value: &str| set(cosmic, folder, key, value);
        let component = |base: &str| {
            format!(
                "(\n    base: \"{base}\",\n    hover: \"#C1A846FF\",\n    on: \"#000000FF\",\n)"
            )
        };
        set(
            "background",
            &format!(
                "(\n    base: \"{background}\",\n    component: {},\n    \
                 divider: \"#414833FF\",\n    on: \"#DEE1E4FF\",\n    small_widget: \"#24221D40\",\n)",
                component("#252E10FF")
            ),
        );
        set("accent", &component("#D4BA58FF"));
        set("accent_text", accent_text);
        set("destructive", &component("#FDA1A0FF"));
        set("success", &component("#92CF9CFF"));
        set("warning", &component("#FFA37DFF"));
        set(
            "palette",
            "(\n    name: \"Mirror Grove Dark\",\n    accent_purple: \"#E79CFEFF\",\n    \
             accent_yellow: \"#F7E062FF\",\n    ext_pink: \"#F93A83FF\",\n)",
        );
    }

    /// Replaces the file, as COSMIC does.
    fn set(cosmic: &Path, folder: &str, key: &str, value: &str) {
        let folder = cosmic.join(folder);
        let new = folder.join(".atomicwrite");
        fs::create_dir_all(&new).unwrap();
        fs::write(new.join(key), value).unwrap();
        fs::rename(new.join(key), folder.join(key)).unwrap();
        fs::remove_dir(new).unwrap();
    }

    fn settings(folder: &Path) -> Settings {
        Settings {
            own: folder.join("own/cosmic"),
            defaults: vec![folder.join("missing"), folder.join("system/cosmic")],
        }
    }

    #[test]
    fn takes_the_colors_of_a_theme() {
        let folder = tempfile::tempdir().unwrap();
        let settings = settings(folder.path());
        write_theme(&settings.own, DARK, "#121A00FF", "None");
        assert_eq!(
            settings.theme().unwrap(),
            "background = \"#121A00\"\nforeground = \"#DEE1E4\"\naccent = \"#D4BA58\"\n\
             red = \"#FDA1A0\"\ngreen = \"#92CF9C\"\nyellow = \"#F7E062\"\nmagenta = \"#E79CFE\"\n"
        );
    }

    #[test]
    fn only_a_dark_theme_uses_the_accent_for_text() {
        let folder = tempfile::tempdir().unwrap();
        let settings = settings(folder.path());
        write_theme(&settings.own, DARK, "#333333FF", "Some(\"#FF9F98FF\")");
        write_theme(&settings.own, LIGHT, "#D7D7D7FF", "Some(\"#000000FF\")");
        let has_accent = |accent| settings.theme().unwrap().contains(accent);
        assert!(has_accent("accent = \"#FF9F98\""));
        set(&settings.own, MODE, "is_dark", "false");
        assert!(has_accent("accent = \"#D4BA58\""));
    }

    #[test]
    fn what_the_user_did_not_change_comes_from_the_system() {
        let folder = tempfile::tempdir().unwrap();
        let settings = settings(folder.path());
        let system = &settings.defaults[1];
        write_theme(system, DARK, "#1B1B1BFF", "None");
        set(&settings.own, DARK, "accent", "(base: \"#63D0DFFF\")");
        let theme = settings.theme().unwrap();
        assert!(theme.contains("background = \"#1B1B1B\""));
        assert!(theme.contains("accent = \"#63D0DF\""));
    }

    #[test]
    fn an_unknown_version_is_an_error() {
        let folder = tempfile::tempdir().unwrap();
        let settings = settings(folder.path());
        let is_missing = || {
            let result = settings.follow_theme(|_| ControlFlow::Continue(()));
            result.unwrap_err().kind() == io::ErrorKind::NotFound
        };
        assert!(is_missing());
        // Version 1 had numbers.
        write_theme(&settings.own, DARK, "#1B1B1BFF", "None");
        set(
            &settings.own,
            DARK,
            "background",
            "(base: (red: 0.1, green: 0.1, blue: 0.1, alpha: 1.0), on: (red: 1.0))",
        );
        assert!(is_missing());
    }

    #[test]
    fn follows_the_theme_and_the_mode() {
        let folder = tempfile::tempdir().unwrap();
        let settings = settings(folder.path());
        write_theme(&settings.defaults[1], DARK, "#000001FF", "None");
        write_theme(&settings.defaults[1], LIGHT, "#FFFFF1FF", "None");
        let own = settings.own.clone();
        let follower = Follower::new(move |on_change| {
            settings.follow_theme(|theme| {
                let background = theme.lines().next().unwrap();
                on_change(background.replace("#FFFFF2", "last"))
            })
        });
        assert_eq!(follower.next(), "background = \"#000001\"");
        // Neither folder of the user exists yet.
        write_theme(&own, DARK, "#000002FF", "None");
        assert_eq!(follower.next(), "background = \"#000002\"");
        set(&own, MODE, "is_dark", "false");
        assert_eq!(follower.next(), "background = \"#FFFFF1\"");
        write_theme(&own, LIGHT, "#FFFFF2FF", "None");
        assert_eq!(follower.next(), "background = \"last\"");
        follower.finish();
    }
}
