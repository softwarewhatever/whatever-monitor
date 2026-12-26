use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

/// The picture behind the desktop, if there is one and the desktop says where it is.
///
/// Runs programs and reads files, so do not call it on the UI thread.
pub fn wallpaper() -> Option<PathBuf> {
    let desktops = env::var("XDG_CURRENT_DESKTOP").ok()?;
    // Derivatives list themselves first, like "ubuntu:GNOME".
    let location =
        desktops
            .split(':')
            .find_map(|desktop| match desktop.to_ascii_lowercase().as_str() {
                "gnome" | "unity" | "budgie" | "pantheon" => gnome(),
                "x-cinnamon" => setting("org.cinnamon.desktop.background", "picture-uri"),
                "mate" => setting("org.mate.background", "picture-filename"),
                "kde" => kde(),
                _ => None,
            })?;
    picture_at(parse_location(&location)?)
}

fn gnome() -> Option<String> {
    const SCHEMA: &str = "org.gnome.desktop.background";
    // A plain color covers the picture, which stays configured.
    if setting(SCHEMA, "picture-options").as_deref() == Some("none") {
        return None;
    }
    let is_dark = setting("org.gnome.desktop.interface", "color-scheme")
        .is_some_and(|scheme| scheme == "prefer-dark");
    is_dark
        .then(|| setting(SCHEMA, "picture-uri-dark"))
        .flatten()
        .or_else(|| setting(SCHEMA, "picture-uri"))
}

/// `None` also for an empty setting.
fn setting(schema: &str, key: &str) -> Option<String> {
    let output = Command::new("gsettings")
        .args(["get", schema, key])
        .output()
        .ok()
        .filter(|output| output.status.success())?;
    let text = String::from_utf8(output.stdout).ok()?;
    parse_setting(&text).map(str::to_owned)
}

/// Takes the quotes off a string printed by `gsettings`.
fn parse_setting(text: &str) -> Option<&str> {
    let text = text.trim();
    ['\'', '"']
        .into_iter()
        .find_map(|quote| text.strip_prefix(quote)?.strip_suffix(quote))
        .filter(|value| !value.is_empty())
}

fn kde() -> Option<String> {
    let config = env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| Some(PathBuf::from(env::var_os("HOME")?).join(".config")))?;
    let layout = config.join("plasma-org.kde.plasma.desktop-appletsrc");
    parse_kde(&fs::read_to_string(layout).ok()?).map(str::to_owned)
}

/// The first screen's picture in Plasma's desktop layout.
fn parse_kde(layout: &str) -> Option<&str> {
    let mut is_wallpaper = false;
    layout.lines().find_map(|line| {
        if line.starts_with('[') {
            is_wallpaper = line.contains("[Wallpaper][org.kde.image]");
        }
        line.strip_prefix("Image=")
            .filter(|location| is_wallpaper && !location.is_empty())
    })
}

/// Desktops store either a path or a `file:` URI.
fn parse_location(location: &str) -> Option<PathBuf> {
    let path = match location.strip_prefix("file://") {
        Some(encoded) => decode_percent(encoded)?,
        None => location.to_owned(),
    };
    Some(PathBuf::from(path)).filter(|path| path.is_absolute())
}

fn decode_percent(encoded: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(encoded.len());
    let mut rest = encoded.as_bytes();
    while let [byte, tail @ ..] = rest {
        rest = tail;
        if *byte == b'%' {
            let (digits, tail) = tail.split_at_checked(2)?;
            bytes.push(u8::from_str_radix(str::from_utf8(digits).ok()?, 16).ok()?);
            rest = tail;
        } else {
            bytes.push(*byte);
        }
    }
    String::from_utf8(bytes).ok()
}

/// Finds a picture in what a desktop may use in place of one: GNOME's slideshows and Plasma's
/// packages of the same picture in several sizes.
fn picture_at(path: PathBuf) -> Option<PathBuf> {
    if path.is_dir() {
        return largest_file(&path.join("contents/images"));
    }
    if path.extension().is_some_and(|extension| extension == "xml") {
        return first_slide(&fs::read_to_string(path).ok()?);
    }
    Some(path)
}

fn largest_file(folder: &Path) -> Option<PathBuf> {
    fs::read_dir(folder)
        .ok()?
        .flatten()
        .max_by_key(|entry| entry.metadata().map_or(0, |metadata| metadata.len()))
        .map(|entry| entry.path())
}

fn first_slide(slideshow: &str) -> Option<PathBuf> {
    let (_, file) = slideshow.split_once("<file>")?;
    let (file, _) = file.split_once("</file>")?;
    // The path may be inside `<size>` elements, one for each resolution.
    file.split(['<', '>'])
        .map(str::trim)
        .find(|text| text.starts_with('/'))
        .map(PathBuf::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_gsettings_prints() {
        assert_eq!(parse_setting("'file:///a.png'\n"), Some("file:///a.png"));
        assert_eq!(parse_setting("\"/it's.png\"\n"), Some("/it's.png"));
        assert_eq!(parse_setting("''\n"), None);
        assert_eq!(parse_setting("@as []\n"), None);
    }

    #[test]
    fn accepts_paths_and_uris() {
        let parse = |location| parse_location(location);
        assert_eq!(parse("/a b.png"), Some("/a b.png".into()));
        assert_eq!(parse("file:///a%20b%C3%A9.png"), Some("/a bé.png".into()));
        assert_eq!(parse("file:///100%"), None);
        assert_eq!(parse("https://example.com/a.png"), None);
    }

    #[test]
    fn finds_the_picture_in_the_plasma_layout() {
        let layout = "[Containments][1][General]\nImage=/not-this.png\n\n\
            [Containments][1][Wallpaper][org.kde.image][General]\n\
            Image=file:///usr/share/wallpapers/Next/\nSlidePaths=/x\n";
        assert_eq!(
            parse_kde(layout),
            Some("file:///usr/share/wallpapers/Next/")
        );
        assert_eq!(parse_kde("[Containments][1]\nplugin=x\n"), None);
    }

    #[test]
    fn finds_the_first_slide() {
        let simple = "<background><static><file> /day.jxl </file></static>\
            <static><file>/night.jxl</file></static></background>";
        assert_eq!(first_slide(simple), Some("/day.jxl".into()));
        let sizes = "<file>\n<size width=\"800\" height=\"600\">/small.png</size>\n\
            <size width=\"1920\" height=\"1080\">/big.png</size></file>";
        assert_eq!(first_slide(sizes), Some("/small.png".into()));
        assert_eq!(first_slide("<background/>"), None);
    }

    #[test]
    fn finds_the_largest_picture_of_a_package() {
        let package = tempfile::tempdir().unwrap();
        let images = package.path().join("contents/images");
        fs::create_dir_all(&images).unwrap();
        fs::write(images.join("1x1.png"), "a").unwrap();
        fs::write(images.join("2x2.png"), "aaaa").unwrap();
        assert_eq!(
            picture_at(package.path().into()),
            Some(images.join("2x2.png"))
        );
    }
}
