use gpui::{App, Hsla, rgb};
use gpui_m3::Theme;

pub(crate) const COUNT: usize = 8;

/// Eight hues, in an order where neighbors differ the most, also to those who are color blind. They
/// do not follow the theme's seed, which has too few hues to tell this many lines apart.
///
/// Each was given the lightness that works on every chart background a theme may have.
const LIGHT: [u32; COUNT] = [
    0x01519f, 0x993d03, 0x02886d, 0x9b6907, 0x9f3866, 0x00650e, 0x7054ea, 0xe0393d,
];
const DARK: [u32; COUNT] = [
    0x429afc, 0xee6c2c, 0x4ee8c1, 0xe7a22e, 0xf7619d, 0x5fe562, 0xbcb2fe, 0xfe9692,
];

/// The color of one of several lines in a chart. Always give the same thing the same `slot`, whatever
/// else is shown: people remember it by its color. There are eight.
pub fn series_color(slot: usize, cx: &App) -> Hsla {
    color(slot, cx.global::<Theme>().dark)
}

pub(crate) fn color(slot: usize, dark: bool) -> Hsla {
    let colors = if dark { DARK } else { LIGHT };
    rgb(colors[slot % colors.len()]).into()
}
