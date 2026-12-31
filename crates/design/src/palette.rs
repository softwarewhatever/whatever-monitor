use std::ops::RangeInclusive;

use gpui::{Hsla, Rgba, black, rgb, white};
use gpui_m3::{Scheme, SchemeVariant, theme::mix};
use serde::{Deserialize, Serialize};

use crate::{appearance::hex_color, series_colors};

/// The colors of a theme that was made for a whole desktop, such as one of Omarchy or COSMIC. The app
/// takes them as they are, and derives only what is missing. Saved with the config, so that the app starts
/// in them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Palette {
    background: Color,
    foreground: Color,
    accent: Color,
    red: Option<Color>,
    green: Option<Color>,
    yellow: Option<Color>,
    magenta: Option<Color>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
struct Color(#[serde(with = "hex_color")] u32);

impl From<Color> for Hsla {
    fn from(color: Color) -> Self {
        rgb(color.0).into()
    }
}

impl Palette {
    /// What WCAG asks of text and of graphics.
    const TEXT: f32 = 4.5;
    const GRAPHICS: f32 = 3.;
    /// Hues in degrees. Those of red go around 0.
    const RED: RangeInclusive<f32> = -30. ..=25.;
    const YELLOW: RangeInclusive<f32> = 25. ..=70.;
    const GREEN: RangeInclusive<f32> = 70. ..=180.;

    /// Takes the colors from a theme that has them by name, as `#rrggbb`. `None` if it lacks one of
    /// those that everything else depends on.
    pub fn from_names<'a>(get: impl Fn(&str) -> Option<&'a str>) -> Option<Self> {
        let color = |name| hex_color::parse(get(name)?).map(Color);
        // Older themes number their colors, as terminals do.
        let either = |name, number| color(name).or_else(|| color(number));
        Some(Self {
            background: color("background")?,
            foreground: color("foreground")?,
            accent: color("accent")?,
            red: either("red", "color1"),
            green: either("green", "color2"),
            yellow: either("yellow", "color3"),
            magenta: either("magenta", "color5"),
        })
    }

    /// Goes by the background itself: that is what everything has to be legible on.
    pub(crate) fn is_dark(&self) -> bool {
        // As far from black as from white, in contrast.
        luminance(self.background.into()) < 0.18
    }

    pub(crate) fn scheme(&self) -> Scheme {
        let dark = self.is_dark();
        // Colors that are hard to see move toward `near`, and what is behind them toward `far`.
        let (near, far) = if dark {
            (white(), black())
        } else {
            (black(), white())
        };
        let (background, foreground) = (self.background.into(), self.foreground.into());
        let raised = |amount| mix(foreground, background, amount);
        let highest = raised(0.14);
        let on_surface = legible(foreground, highest, Self::TEXT, near);

        // Charts are drawn on it, in the primary color or in those of the series.
        let secondary_container = (0..series_colors::COUNT)
            .map(|slot| series_colors::color(slot, dark))
            .fold(
                mix(self.accent.into(), background, 0.14),
                |container, line| legible(container, line, Self::GRAPHICS, far),
            );
        let accent = |color: Hsla| {
            let on_charts = legible(color, secondary_container, Self::GRAPHICS, near);
            legible(on_charts, background, Self::TEXT, near)
        };
        let content_on = |color: Hsla| {
            [background, black(), white()]
                .into_iter()
                .find(|content| contrast_ratio(*content, color) >= Self::TEXT)
                .unwrap_or(near)
        };
        let container = |color: Hsla| {
            let container = mix(color, background, 0.3);
            (container, legible(on_surface, container, Self::TEXT, near))
        };

        let primary = accent(self.accent.into());
        let base = Scheme::from_seed_variant(primary, dark, SchemeVariant::TonalSpot, 0.);
        // Many themes call a color red or green that is not. Here it has to mean something.
        let status = |color: Option<Color>, hues, fallback| {
            let color = color.map(Hsla::from).filter(|color| has_hue(*color, hues));
            accent(color.unwrap_or(fallback))
        };
        let error = status(self.red, Self::RED, base.error);
        let tertiary = accent(self.magenta.map_or(base.tertiary, Hsla::from));
        let secondary = accent(mix(foreground, primary, 0.5));
        let (primary_container, on_primary_container) = container(primary);
        let (tertiary_container, on_tertiary_container) = container(tertiary);
        let (error_container, on_error_container) = container(error);

        Scheme {
            primary,
            on_primary: content_on(primary),
            primary_container,
            on_primary_container,
            secondary,
            on_secondary: content_on(secondary),
            secondary_container,
            on_secondary_container: legible(on_surface, secondary_container, Self::TEXT, near),
            tertiary,
            on_tertiary: content_on(tertiary),
            tertiary_container,
            on_tertiary_container,
            surface: background,
            surface_dim: if dark { background } else { highest },
            surface_bright: if dark { raised(0.18) } else { background },
            surface_container_lowest: mix(far, background, 0.3),
            surface_container_low: raised(0.03),
            surface_container: raised(0.06),
            surface_container_high: raised(0.1),
            surface_container_highest: highest,
            on_surface,
            on_surface_variant: legible(raised(0.72), highest, Self::TEXT, near),
            outline: legible(raised(0.5), background, Self::GRAPHICS, near),
            outline_variant: raised(0.25),
            inverse_surface: on_surface,
            inverse_on_surface: legible(background, on_surface, Self::TEXT, far),
            inverse_primary: legible(self.accent.into(), on_surface, Self::TEXT, far),
            error,
            on_error: content_on(error),
            error_container,
            on_error_container,
            success: status(self.green, Self::GREEN, base.success),
            warning: status(self.yellow, Self::YELLOW, base.warning),
            ..base
        }
    }
}

/// Moves `color` toward `end`, only as far as it takes to stand out from `other`.
fn legible(color: Hsla, other: Hsla, ratio: f32, end: Hsla) -> Hsla {
    const STEPS: u8 = 20;
    (0..STEPS)
        .map(|step| match step {
            // Mixing would round it.
            0 => color,
            step => mix(end, color, f32::from(step) / f32::from(STEPS)),
        })
        .find(|color| contrast_ratio(*color, other) >= ratio)
        .unwrap_or(end)
}

/// Whether it is a color at all, and one of `hues`, in degrees from -30 to 330.
fn has_hue(color: Hsla, hues: RangeInclusive<f32>) -> bool {
    let degrees = color.h * 360.;
    let degrees = if degrees > 330. {
        degrees - 360.
    } else {
        degrees
    };
    color.s >= 0.15 && hues.contains(&degrees)
}

fn luminance(color: Hsla) -> f32 {
    let linear = |channel: f32| {
        if channel <= 0.04045 {
            channel / 12.92
        } else {
            ((channel + 0.055) / 1.055).powf(2.4)
        }
    };
    let Rgba { r, g, b, .. } = color.into();
    0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b)
}

/// As WCAG defines it, from 1 to 21.
pub(crate) fn contrast_ratio(a: Hsla, b: Hsla) -> f32 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn palette(background: u32, foreground: u32, accent: u32) -> Palette {
        Palette {
            background: Color(background),
            foreground: Color(foreground),
            accent: Color(accent),
            red: None,
            green: None,
            yellow: None,
            magenta: None,
        }
    }

    /// Themes that come with Omarchy and COSMIC: the usual ones, and those with the least contrast.
    fn themes() -> [Palette; 20] {
        [
            palette(0x1a1b26, 0xa9b1d6, 0x7aa2f7), // Tokyo Night
            palette(0x1c1c1e, 0xf5f5f7, 0xff9f0a), // Starship
            palette(0x2e3440, 0xd8dee9, 0x81a1c1), // Nord
            palette(0x2d353b, 0xd3c6aa, 0x7fbbb3), // Everforest
            palette(0x222222, 0xc2c2b0, 0x78824b), // Miasma
            palette(0x1f1f28, 0xdcd7ba, 0xdcd7ba), // Kanagawa
            palette(0x000000, 0xffffff, 0x8d8d8d), // Vantablack
            palette(0x05182e, 0xf6dcac, 0xfaa968), // Retro 82
            palette(0x1b1b1b, 0xe7e7e7, 0x63d0df), // COSMIC Dark
            palette(0x121a00, 0xdee1e4, 0xd4ba58), // Mirror Grove Dark
            palette(0x4a3e47, 0xdadada, 0xf2bee4), // Still Peaks Dark
            palette(0x333333, 0xffffff, 0xff9f98), // Universe Red Dark
            palette(0xfaf4ed, 0x575279, 0x56949f), // Rose Pine
            palette(0xeff1f5, 0x4c4f69, 0x1e66f5), // Catppuccin Latte
            palette(0xfffcf0, 0x100f0f, 0x205ea6), // Flexoki Light
            palette(0xffffff, 0x000000, 0x6e6e6e), // White
            palette(0xd7d7d7, 0x121212, 0x2e496d), // COSMIC Light
            palette(0xcbc5b5, 0x0c0400, 0x014e6c), // Dunes Light
            palette(0xe7ced5, 0x180c09, 0x523c69), // Still Peaks Light
            palette(0xd7d7d7, 0x090909, 0xbc5d3d), // Universe Orange Light
        ]
    }

    #[test]
    fn every_theme_is_legible() {
        for palette in themes() {
            let scheme = palette.scheme();
            let dark = palette.is_dark();
            let assert_ratio = |name: &str, a, b, least: f32| {
                let ratio = contrast_ratio(a, b);
                // Colors are rounded on their way.
                assert!(ratio >= least - 0.05, "{name}: {ratio} with {palette:?}");
            };
            let chart = scheme.secondary_container;
            assert_ratio("line", scheme.primary, chart, 3.);
            for slot in 0..series_colors::COUNT {
                assert_ratio("series", series_colors::color(slot, dark), chart, 3.);
            }
            for (name, text, behind) in [
                ("text", scheme.on_surface, scheme.surface_container_highest),
                (
                    "quiet text",
                    scheme.on_surface_variant,
                    scheme.surface_container_highest,
                ),
                ("chart text", scheme.on_secondary_container, chart),
                ("primary", scheme.primary, scheme.surface),
                ("on primary", scheme.on_primary, scheme.primary),
                ("on tertiary", scheme.on_tertiary, scheme.tertiary),
                (
                    "primary container",
                    scheme.on_primary_container,
                    scheme.primary_container,
                ),
                (
                    "tertiary container",
                    scheme.on_tertiary_container,
                    scheme.tertiary_container,
                ),
                ("error", scheme.error, scheme.surface),
                (
                    "error container",
                    scheme.on_error_container,
                    scheme.error_container,
                ),
                ("inverse", scheme.inverse_on_surface, scheme.inverse_surface),
                (
                    "inverse primary",
                    scheme.inverse_primary,
                    scheme.inverse_surface,
                ),
            ] {
                assert_ratio(name, text, behind, 4.5);
            }
        }
    }

    #[test]
    fn colors_that_are_legible_stay_as_they_are() {
        let scheme = palette(0x1a1b26, 0xa9b1d6, 0x7aa2f7).scheme();
        assert_eq!(scheme.surface, rgb(0x1a1b26).into());
        assert_eq!(scheme.on_surface, rgb(0xa9b1d6).into());
        assert_eq!(scheme.primary, rgb(0x7aa2f7).into());
    }

    #[test]
    fn the_background_tells_dark_from_light() {
        let dark = themes().map(|palette| palette.is_dark());
        assert_eq!(dark, std::array::from_fn(|index| index < 12));
    }

    #[test]
    fn a_red_that_is_not_red_is_no_error() {
        let mut theme = palette(0x1a1b26, 0xa9b1d6, 0x7aa2f7);
        let fallback = theme.scheme().error;
        // Those of Lumon, Hackerman and Vantablack.
        for not_red in [0x4d86b0, 0x50f872, 0xa4a4a4] {
            theme.red = Some(Color(not_red));
            assert_eq!(theme.scheme().error, fallback);
        }
        for red in [0xf7768e, 0xff5f4a] {
            theme.red = Some(Color(red));
            assert_eq!(theme.scheme().error, rgb(red).into());
        }
    }

    #[test]
    fn takes_colors_by_name_or_by_number() {
        let names = [
            ("background", "#000001"),
            ("foreground", "#FFFFFF"),
            ("accent", "#00ff00"),
            ("color1", "#ff0000"),
            ("green", "not a color"),
        ];
        let from = |names: &[(&str, &'static str)]| {
            Palette::from_names(|wanted| {
                let (_, color) = names.iter().find(|(name, _)| *name == wanted)?;
                Some(*color)
            })
        };
        let expected = Palette {
            red: Some(Color(0xff0000)),
            ..palette(0x000001, 0xffffff, 0x00ff00)
        };
        assert_eq!(from(&names), Some(expected));
        assert_eq!(from(&names[1..]), None);
    }
}
