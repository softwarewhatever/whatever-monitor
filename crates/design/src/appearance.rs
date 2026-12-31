use std::time::{Duration, Instant};

use gpui::{App, Global, Hsla, Rgba, rgb};
use gpui_m3::{
    MotionSettings, Scheme, SchemeVariant, Theme,
    theme::{ROBOTO_FONT_FAMILY, set_font_family},
};
use serde::{Deserialize, Serialize};

use crate::Palette;

/// How the app looks: everything Material 3 lets a user choose. The app saves it, so the names of
/// fields and variants here are part of its config file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Appearance {
    pub engine: ColorEngine,
    /// The color the engine derives the others from, as `0xRRGGBB`.
    #[serde(with = "hex_color")]
    seed: u32,
    /// While the app follows the system, this is the mode that the system was last known to have.
    pub dark: bool,
    /// Whether `dark` changes with the system. Whoever has a window does that.
    pub follow_system: bool,
    /// From -100 (soft) through 0 (standard) to 100 (most legible).
    pub contrast: i8,
    pub typeface: Typeface,
    /// Everything jumps instead of moving.
    pub reduced_motion: bool,
    /// While the app follows the theme of the desktop, its colors as last known. They take the place of
    /// everything above that is about colors, which stays as it was for when this is turned off.
    #[serde(alias = "omarchy")]
    pub desktop_theme: Option<Palette>,
}

impl Default for Appearance {
    fn default() -> Self {
        Self {
            engine: ColorEngine::Dynamic(SchemeVariant::TonalSpot),
            seed: 0x3f8f86,
            dark: true,
            follow_system: false,
            contrast: 0,
            typeface: Typeface::GoogleSansFlex,
            reduced_motion: false,
            desktop_theme: None,
        }
    }
}

impl Appearance {
    pub fn seed(&self) -> Hsla {
        rgb(self.seed).into()
    }

    pub fn set_seed(&mut self, color: Hsla) {
        let Rgba { r, g, b, .. } = color.into();
        self.seed = [r, g, b].into_iter().fold(0, |seed, channel| {
            seed << 8 | (channel.clamp(0., 1.) * 255.).round() as u32
        });
    }

    /// The seed as `#rrggbb`.
    pub fn seed_hex(&self) -> String {
        format!("#{:06x}", self.seed)
    }

    /// The main color and the accent that every engine would give, to show them side by side.
    pub fn previews(&self) -> Vec<(ColorEngine, [Hsla; 2])> {
        let preview = |engine| {
            let scheme = Self { engine, ..*self }.engine_scheme();
            (engine, [scheme.primary, scheme.tertiary_container])
        };
        ColorEngine::all().map(preview).collect()
    }

    fn scheme(&self) -> Scheme {
        match self.desktop_theme {
            Some(palette) => palette.scheme(),
            None => self.engine_scheme(),
        }
    }

    fn is_dark(&self) -> bool {
        self.desktop_theme
            .map_or(self.dark, |palette| palette.is_dark())
    }

    fn engine_scheme(&self) -> Scheme {
        let variant = match self.engine {
            ColorEngine::Dynamic(variant) => variant,
            ColorEngine::Baseline if self.dark => return Scheme::baseline_dark(),
            ColorEngine::Baseline => return Scheme::baseline_light(),
        };
        let at_contrast =
            |contrast| Scheme::from_seed_variant(self.seed(), self.dark, variant, contrast);
        let scheme = at_contrast(f32::from(self.contrast) / 100.);
        // The secondary container backs the chart and the tracks of the bars, which are drawn in the
        // primary color. M3 does not pair those two: with more contrast both move to the same tone.
        // At its lowest contrast level the container stays clear of every primary color.
        Scheme {
            secondary_container: at_contrast(-1.).secondary_container,
            on_secondary_container: if self.contrast > 0 {
                // The usual color is meant for the container this one replaces.
                scheme.on_surface
            } else {
                scheme.on_secondary_container
            },
            ..scheme
        }
    }
}

/// Saves a color as `"#rrggbb"`.
pub(crate) mod hex_color {
    use serde::{Deserialize, Deserializer, Serializer, de::Error};

    pub fn serialize<S: Serializer>(color: &u32, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(&format_args!("#{color:06x}"))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<u32, D::Error> {
        let text = String::deserialize(deserializer)?;
        parse(&text).ok_or_else(|| D::Error::custom("a color looks like #3f8f86"))
    }

    pub fn parse(text: &str) -> Option<u32> {
        text.strip_prefix('#')
            .filter(|hex| hex.len() == 6 && hex.bytes().all(|digit| digit.is_ascii_hexdigit()))
            .and_then(|hex| u32::from_str_radix(hex, 16).ok())
    }
}

/// Where the colors come from. Saved as one name, whether it is a variant of `Dynamic` or not.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ColorEngine {
    /// The fixed palette of the Material 3 specification.
    Baseline,
    /// Derived from the seed color.
    #[serde(untagged)]
    Dynamic(#[serde(with = "SavedVariant")] SchemeVariant),
}

/// Lets serde save [`SchemeVariant`], which is not ours. Does not compile if they differ.
#[derive(Serialize, Deserialize)]
#[serde(remote = "SchemeVariant", rename_all = "kebab-case")]
enum SavedVariant {
    TonalSpot,
    Expressive,
    Vibrant,
    Neutral,
    Monochrome,
    Fidelity,
    Content,
    Rainbow,
    FruitSalad,
}

impl ColorEngine {
    pub fn all() -> impl Iterator<Item = Self> {
        [Self::Baseline]
            .into_iter()
            .chain(SchemeVariant::ALL.map(Self::Dynamic))
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Baseline => "Baseline",
            Self::Dynamic(variant) => variant.label(),
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::Baseline => "The fixed purple palette of Material 3",
            Self::Dynamic(variant) => match variant {
                SchemeVariant::TonalSpot => "Calm colors around yours, the Material 3 default",
                SchemeVariant::Expressive => "Playful, with accents far from your color",
                SchemeVariant::Vibrant => "As colorful as it gets",
                SchemeVariant::Neutral => "Almost gray, with a hint of your color",
                SchemeVariant::Monochrome => "Pure grays",
                SchemeVariant::Fidelity => "Stays true to your color",
                SchemeVariant::Content => "True to your color, with accents next to it",
                SchemeVariant::Rainbow => "Colorful accents on gray surfaces",
                SchemeVariant::FruitSalad => "Bold, with accents beside your color",
            },
        }
    }

    pub fn uses_seed(self) -> bool {
        !matches!(
            self,
            Self::Baseline | Self::Dynamic(SchemeVariant::Monochrome)
        )
    }

    pub fn uses_contrast(self) -> bool {
        self != Self::Baseline
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Typeface {
    /// It took the place of Inter.
    #[serde(alias = "inter")]
    GoogleSansFlex,
    Roboto,
}

impl Typeface {
    pub const ALL: [Self; 2] = [Self::GoogleSansFlex, Self::Roboto];

    /// Also the name of the font family.
    pub fn label(self) -> &'static str {
        match self {
            Self::GoogleSansFlex => "Google Sans Flex",
            Self::Roboto => ROBOTO_FONT_FAMILY,
        }
    }
}

struct Applied(Appearance);

impl Global for Applied {}

/// Makes the whole app look like `appearance`. The colors blend into the new ones, except for the
/// first time.
pub fn set_appearance(appearance: Appearance, cx: &mut App) {
    let previous = cx.try_global::<Applied>().map(|applied| applied.0);
    if previous == Some(appearance) {
        return;
    }
    cx.set_global(Applied(appearance));
    set_font_family(appearance.typeface.label());
    MotionSettings::sync(appearance.reduced_motion, cx);

    let (scheme, dark) = (appearance.scheme(), appearance.is_dark());
    if previous.is_none() || appearance.reduced_motion {
        cx.default_global::<Blend>().0 = None;
        Theme::set_scheme(scheme, dark, cx);
    } else {
        blend_into(scheme, dark, cx);
    }
}

/// The colors on their way to a new scheme, if they are.
///
/// `gpui_m3::animate_scheme` starts over with every change and begins slowly, so the colors would
/// stand still while a slider or the color picker is dragged. This one keeps closing in on whatever
/// the target is by now.
#[derive(Default)]
struct Blend(Option<Target>);

impl Global for Blend {}

#[derive(Clone, Copy)]
struct Target {
    scheme: Scheme,
    dark: bool,
    since: Instant,
}

impl Blend {
    const FRAME: Duration = Duration::from_millis(16);
    /// Seconds to cover 63% of the difference.
    const TIME_CONSTANT: f32 = 0.09;
    /// By now the difference is under 1%, and the target is set exactly.
    const DURATION: Duration = Duration::from_millis(450);
}

fn blend_into(scheme: Scheme, dark: bool, cx: &mut App) {
    let target = Target {
        scheme,
        dark,
        since: Instant::now(),
    };
    let is_running = cx.default_global::<Blend>().0.replace(target).is_some();
    // Redraws even if only the typeface changed.
    cx.refresh_windows();
    if is_running {
        return;
    }
    cx.spawn(async move |cx| {
        let mut previous = Instant::now();
        loop {
            cx.background_executor().timer(Blend::FRAME).await;
            let now = Instant::now();
            let elapsed = now.duration_since(previous).as_secs_f32();
            previous = now;
            let is_done = cx.update(|cx| {
                let Some(target) = cx.global::<Blend>().0 else {
                    return true;
                };
                let is_done = now.duration_since(target.since) >= Blend::DURATION;
                let scheme = if is_done {
                    cx.set_global(Blend(None));
                    target.scheme
                } else {
                    let step = 1. - (-elapsed / Blend::TIME_CONSTANT).exp();
                    Theme::of(cx).lerp(&target.scheme, step)
                };
                Theme::set_scheme(scheme, target.dark, cx);
                is_done
            });
            if is_done {
                return;
            }
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{palette::contrast_ratio, series_colors};

    #[test]
    fn the_chart_and_text_stay_legible_with_every_setting() {
        for engine in ColorEngine::all() {
            for seed in [0x3f8f86, 0xff0000, 0xffff00, 0x0000ff, 0x000000, 0xffffff] {
                for dark in [true, false] {
                    for contrast in [-100, -50, 0, 10, 30, 50, 100] {
                        let appearance = Appearance {
                            engine,
                            seed,
                            dark,
                            contrast,
                            ..Appearance::default()
                        };
                        let scheme = appearance.scheme();
                        let container = scheme.secondary_container;
                        // What WCAG asks of graphics and of text.
                        let line = contrast_ratio(scheme.primary, container);
                        assert!(line >= 3., "line {line} with {appearance:?}");
                        for slot in 0..8 {
                            let line = contrast_ratio(series_colors::color(slot, dark), container);
                            assert!(line >= 3., "line {slot}: {line} with {appearance:?}");
                        }
                        let text = contrast_ratio(scheme.on_secondary_container, container);
                        assert!(text >= 4.45, "text {text} with {appearance:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn a_seed_survives_the_round_trip_through_a_color() {
        let mut appearance = Appearance::default();
        for seed in [0x000000, 0xffffff, 0x3f8f86, 0x0102fe] {
            appearance.set_seed(rgb(seed).into());
            assert_eq!(appearance.seed, seed);
        }
        assert_eq!(appearance.seed_hex(), "#0102fe");
    }
}
