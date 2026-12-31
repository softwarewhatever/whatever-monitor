//! Follows the theme of the desktop, if it has one that is known, as Omarchy and COSMIC do.
//!
//! The current theme is always known here, so that it can be offered. The app only looks like it while
//! `Appearance::desktop_theme` is set, which keeps the colors for the next start too.

use std::{ops::ControlFlow, thread};

use gpui::{App, Global};
use monitor_design::Palette;
use toml::Table;

use crate::{config::AppConfig, platform};

/// The colors that the desktop has now. Absent if it has no theme that is known.
#[derive(Clone, Copy)]
struct DesktopTheme(Palette);

impl Global for DesktopTheme {}

/// The theme to offer: that of the desktop, or the last known one if the app still uses it.
pub fn theme(cx: &App) -> Option<Palette> {
    let current = cx.try_global::<DesktopTheme>().map(|theme| theme.0);
    current.or(cx.global::<AppConfig>().appearance.desktop_theme)
}

/// Follows the theme from now on. Needs the config.
pub fn init(cx: &mut App) {
    let (sender, themes) = async_channel::unbounded();
    thread::Builder::new()
        .name("desktop-theme".to_owned())
        .spawn(move || {
            let result = platform::follow_desktop_theme(|colors| {
                match parse(&colors) {
                    Some(palette) if sender.send_blocking(palette).is_err() => {
                        return ControlFlow::Break(());
                    }
                    Some(_) => {}
                    None => log::warn!("the desktop theme has no colors that can be used"),
                }
                ControlFlow::Continue(())
            });
            if let Err(error) = result {
                log::debug!("not following a desktop theme: {error}");
            }
        })
        .expect("failed to spawn the theme thread");
    cx.spawn(async move |cx| {
        while let Ok(palette) = themes.recv().await {
            cx.update(|cx| apply(palette, cx));
        }
    })
    .detach();
}

fn parse(colors: &str) -> Option<Palette> {
    let colors: Table = colors.parse().ok()?;
    Palette::from_names(|name| colors.get(name)?.as_str())
}

pub fn apply(palette: Palette, cx: &mut App) {
    cx.set_global(DesktopTheme(palette));
    let used = cx.global::<AppConfig>().appearance.desktop_theme;
    if used.is_some_and(|used| used != palette) {
        AppConfig::update(cx, |config| config.appearance.desktop_theme = Some(palette));
    }
    // The appearance dialog may be open, and offers it.
    cx.refresh_windows();
}

#[cfg(test)]
pub mod testing {
    use super::*;

    pub fn palette(background: &str) -> Palette {
        let colors = format!(
            "mode = 'dark'\naccent = '#7aa2f7'\nbackground = '{background}'\nforeground = '#a9b1d6'\n\
             red = '#f7768e'"
        );
        parse(&colors).unwrap()
    }
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;

    use super::{testing::palette, *};
    use crate::views::testing::fake_app;

    #[test]
    fn a_broken_theme_is_none() {
        assert_eq!(parse("accent = "), None);
        assert_eq!(parse("accent = '#7aa2f7'"), None);
        assert_eq!(parse("accent = 1\nbackground = 2\nforeground = 3"), None);
    }

    #[gpui::test]
    fn the_app_follows_only_if_asked(cx: &mut TestAppContext) {
        let _app = cx.update(fake_app);
        let used = |cx: &App| cx.global::<AppConfig>().appearance.desktop_theme;
        let (night, day) = (palette("#1a1b26"), palette("#ffffff"));
        cx.update(|cx| {
            assert_eq!(theme(cx), None);
            apply(night, cx);
            assert_eq!((theme(cx), used(cx)), (Some(night), None));

            AppConfig::update(cx, |config| config.appearance.desktop_theme = Some(night));
            apply(day, cx);
            assert_eq!((theme(cx), used(cx)), (Some(day), Some(day)));
        });
    }

    #[gpui::test]
    fn a_theme_in_use_can_be_turned_off_on_another_desktop(cx: &mut TestAppContext) {
        let _app = cx.update(fake_app);
        let night = palette("#1a1b26");
        cx.update(|cx| {
            AppConfig::update(cx, |config| config.appearance.desktop_theme = Some(night));
            assert_eq!(theme(cx), Some(night));
        });
    }
}
