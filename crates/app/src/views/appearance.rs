use gpui::{
    Context, Div, Entity, FocusHandle, Hsla, IntoElement, Pixels, Render, SharedString, Window,
    div, prelude::*, px, rgb,
};
use monitor_design::{
    Appearance, Button, ColorEngine, ColorSwatches, Connected, Emblem, HsvPicker, Modal, Palette,
    SEAM, SchemeVariant, Segment, SegmentedButtons, ShapeChoice, ShapeName, Slider, Switch, Theme,
    TypeScaleExt, Typeface, font_family, presence, type_scale,
};

use super::{picture_colors::PictureColors, system_theme::is_dark};
use crate::{config::AppConfig, desktop_theme};

/// Edits the app config's [`Appearance`]. The app itself is the preview: every change applies at
/// once.
pub struct AppearanceDialog {
    open: bool,
    focus: FocusHandle,
    picture: Entity<PictureColors>,
    previews: Option<Previews>,
}

/// The colors of every engine. Kept, since they take a while to work out and rarely change.
struct Previews {
    /// What they were made from, whatever its engine.
    appearance: Appearance,
    colors: Vec<(ColorEngine, [Hsla; 2])>,
}

impl AppearanceDialog {
    const WIDTH: Pixels = px(620.);
    const PICKER_WIDTH: Pixels = px(220.);
    /// The app's own color first, then the baseline's purple.
    const PRESETS: [u32; 7] = [
        0x3f8f86, 0x6750a4, 0x3b6fd4, 0x4c7d2c, 0xc27a0b, 0xb3401e, 0xb3386b,
    ];

    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            open: false,
            focus: cx.focus_handle(),
            picture: cx.new(|_| PictureColors::new()),
            previews: None,
        }
    }

    pub fn show(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open = true;
        // For the Escape key.
        self.focus.focus(window, cx);
        cx.notify();
    }

    fn previews(&mut self, appearance: &Appearance) -> &[(ColorEngine, [Hsla; 2])] {
        let mut wanted = *appearance;
        wanted.engine = ColorEngine::Baseline;
        let kept = self.previews.take();
        let previews = kept
            .filter(|kept| kept.appearance == wanted)
            .unwrap_or_else(|| Previews {
                appearance: wanted,
                colors: wanted.previews(),
            });
        &self.previews.insert(previews).colors
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        self.open = false;
        cx.notify();
    }
}

pub(super) fn change(cx: &mut gpui::App, change: impl FnOnce(&mut Appearance)) {
    AppConfig::update(cx, |config| change(&mut config.appearance));
}

impl Render for AppearanceDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let presence = presence("appearance-presence", self.open, window, cx);
        let appearance = cx.global::<AppConfig>().appearance;
        let this = cx.weak_entity();
        let theme = desktop_theme::theme(cx);
        // A theme brings all the colors, so there are none to choose.
        let own_colors = appearance.desktop_theme.is_none();
        // Only while they can be seen.
        let engines = (presence.is_some() && own_colors)
            .then(|| engines(appearance.engine, self.previews(&appearance), cx));

        div()
            .absolute()
            .inset_0()
            // Lets clicks through while there is no dialog.
            .when(presence.is_none(), |layer| layer.invisible())
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    this.close(cx);
                }
            }))
            .font_family(font_family())
            .children(presence.map(|presence| {
                Modal::new("appearance", "Appearance", move |_, cx| {
                    // Fails only if the window is already closing.
                    let _ = this.update(cx, |this, cx| this.close(cx));
                })
                .width(Self::WIDTH)
                .presence(presence)
                .emblem(Emblem::new("theme", "palette", shape(appearance.engine)).size(px(40.)))
                .children(theme.map(|theme| desktop_theme_switch(theme, !own_colors, cx)))
                .children(engines)
                .when(own_colors, |modal| modal.child(colors(&appearance, cx)))
                .when(own_colors && appearance.engine.uses_seed(), |modal| {
                    modal.child(self.picture.clone())
                })
                .when(own_colors && appearance.engine.uses_contrast(), |modal| {
                    modal.child(contrast(appearance.contrast, cx))
                })
                .child(style(&appearance, cx))
                .action(
                    Button::new("reset", "Reset")
                        .text()
                        .disabled(appearance == Appearance::default())
                        .on_click(|_, _, cx| change(cx, |look| *look = Appearance::default())),
                )
                .action(
                    Button::new("done", "Done")
                        .filled()
                        .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
                )
            }))
    }
}

/// Whether to take the colors from the desktop, and which they are.
fn desktop_theme_switch(theme: Palette, used: bool, cx: &gpui::App) -> Div {
    let switch = Switch::new("desktop-theme", used).on_toggle(move |on, _, cx| {
        change(cx, |look| look.desktop_theme = on.then_some(theme));
    });
    let header = div()
        .flex()
        .items_center()
        .gap_4()
        .child(
            section("Desktop theme", "Use the colors of your desktop", cx)
                .flex_1()
                .min_w_0(),
        )
        .child(
            div()
                .flex_none()
                .debug_selector(|| "desktop-theme".into())
                .child(switch),
        );
    div()
        .flex_none()
        .flex()
        .flex_col()
        .gap_3()
        .child(header)
        .when(used, |section| section.child(palette(cx)))
}

/// Every engine in the colors that it would give.
fn engines(selected: ColorEngine, previews: &[(ColorEngine, [Hsla; 2])], cx: &gpui::App) -> Div {
    const COLUMNS: u16 = 5;
    section("Color engine", selected.description(), cx).child(
        div()
            .grid()
            .grid_cols(COLUMNS)
            .gap_2()
            .children(previews.iter().map(|&(engine, colors)| {
                let label = engine.label();
                div().min_w_0().debug_selector(|| label.into()).child(
                    ShapeChoice::new(label, label, shape(engine), colors)
                        .selected(engine == selected)
                        .on_choose(move |_, cx| change(cx, |look| look.engine = engine)),
                )
            })),
    )
}

/// The livelier the colors, the livelier the shape.
fn shape(engine: ColorEngine) -> ShapeName {
    match engine {
        ColorEngine::Baseline => ShapeName::Circle,
        ColorEngine::Dynamic(variant) => match variant {
            SchemeVariant::TonalSpot => ShapeName::Cookie4,
            SchemeVariant::Expressive => ShapeName::Flower,
            SchemeVariant::Vibrant => ShapeName::Sunny,
            SchemeVariant::Neutral => ShapeName::Square,
            SchemeVariant::Monochrome => ShapeName::Pentagon,
            SchemeVariant::Fidelity => ShapeName::Gem,
            SchemeVariant::Content => ShapeName::Clover4,
            SchemeVariant::Rainbow => ShapeName::Cookie12,
            SchemeVariant::FruitSalad => ShapeName::Puffy,
        },
    }
}

/// The seed, if the engine has one, next to the colors that come out.
fn colors(appearance: &Appearance, cx: &gpui::App) -> Div {
    let uses_seed = appearance.engine.uses_seed();
    let detail = if uses_seed {
        appearance.seed_hex()
    } else {
        "This engine does not take a color".into()
    };
    let set_seed = |color: Hsla, _: &mut Window, cx: &mut gpui::App| {
        change(cx, |look| look.set_seed(color));
    };
    section("Color", detail, cx).child(
        div()
            .flex()
            .gap_6()
            .when(uses_seed, |row| {
                row.child(
                    HsvPicker::new("seed", appearance.seed())
                        .width(AppearanceDialog::PICKER_WIDTH)
                        .on_change(set_seed),
                )
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .when(uses_seed, |column| {
                        let presets = AppearanceDialog::PRESETS.map(|preset| rgb(preset).into());
                        column.child(
                            ColorSwatches::new("presets", presets)
                                .current(appearance.seed())
                                .on_change(set_seed),
                        )
                    })
                    .child(palette(cx)),
            ),
    )
}

/// The main color roles, each with text in the color meant for it.
fn palette(cx: &gpui::App) -> Div {
    let scheme = Theme::of(cx);
    let role = |index, label: &'static str, color, on_color| {
        div()
            .flex_1()
            .min_w_0()
            .h(px(48.))
            .px_3()
            .flex()
            .items_center()
            .connected(index, 6, 3)
            .bg(color)
            .text_color(on_color)
            .type_style(type_scale::LABEL_SMALL)
            .child(div().truncate().child(label))
    };
    let row = || div().flex().gap(SEAM);
    div()
        .flex()
        .flex_col()
        .gap(SEAM)
        .child(row().children([
            role(0, "Primary", scheme.primary, scheme.on_primary),
            role(1, "Secondary", scheme.secondary, scheme.on_secondary),
            role(2, "Tertiary", scheme.tertiary, scheme.on_tertiary),
        ]))
        .child(row().children([
            role(
                3,
                "Container",
                scheme.primary_container,
                scheme.on_primary_container,
            ),
            role(
                4,
                "Container",
                scheme.secondary_container,
                scheme.on_secondary_container,
            ),
            role(
                5,
                "Container",
                scheme.tertiary_container,
                scheme.on_tertiary_container,
            ),
        ]))
}

fn contrast(percent: i8, cx: &gpui::App) -> Div {
    let label = match percent {
        0 => "Standard".into(),
        percent => format!("{percent:+}%"),
    };
    section("Contrast", label, cx).child(
        Slider::new("contrast", percent.into(), -100. ..=100.)
            .centered()
            .step(10.)
            .width(AppearanceDialog::WIDTH - px(48.))
            .on_change(|percent, _, cx| {
                change(cx, |look| look.contrast = percent.round() as i8);
            }),
    )
}

/// How it is decided whether the app is dark.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    System,
    Dark,
    Light,
}

impl Mode {
    const ALL: [Self; 3] = [Self::System, Self::Dark, Self::Light];

    fn of(appearance: &Appearance) -> Self {
        match (appearance.follow_system, appearance.dark) {
            (true, _) => Self::System,
            (false, true) => Self::Dark,
            (false, false) => Self::Light,
        }
    }

    fn apply(self, appearance: &mut Appearance, system_is_dark: bool) {
        appearance.follow_system = self == Self::System;
        appearance.dark = match self {
            Self::System => system_is_dark,
            Self::Dark => true,
            Self::Light => false,
        };
    }

    fn label(self) -> &'static str {
        match self {
            Self::System => "System",
            Self::Dark => "Dark",
            Self::Light => "Light",
        }
    }

    fn icon(self) -> &'static str {
        match self {
            Self::System => "monitor",
            Self::Dark => "moon",
            Self::Light => "sun",
        }
    }
}

fn style(appearance: &Appearance, cx: &gpui::App) -> Div {
    let mode = Mode::of(appearance);
    let mode = Mode::ALL.iter().position(|other| *other == mode);
    let typeface = Typeface::ALL
        .iter()
        .position(|typeface| *typeface == appearance.typeface);
    let choice = |label: &'static str, control: SegmentedButtons| {
        div()
            .flex_none()
            .flex()
            .flex_col()
            .gap_2()
            .child(heading(label, cx))
            .child(div().flex().child(control))
    };
    div()
        .flex()
        .flex_wrap()
        .justify_between()
        .gap_4()
        // A theme is either dark or light.
        .when(appearance.desktop_theme.is_none(), |row| {
            row.child(choice(
                "Mode",
                SegmentedButtons::new(
                    "mode",
                    Mode::ALL.map(|mode| Segment::label(mode.label()).with_icon(mode.icon())),
                    mode.unwrap_or_default(),
                )
                .on_change(|index, window, cx| {
                    let system_is_dark = is_dark(window.appearance());
                    change(cx, |look| Mode::ALL[index].apply(look, system_is_dark));
                }),
            ))
        })
        .child(choice(
            "Font",
            SegmentedButtons::new(
                "typeface",
                Typeface::ALL.map(|typeface| Segment::label(typeface.label())),
                typeface.unwrap_or_default(),
            )
            .on_change(|index, _, cx| change(cx, |look| look.typeface = Typeface::ALL[index])),
        ))
        .child(choice(
            "Motion",
            SegmentedButtons::new(
                "motion",
                [Segment::label("Full"), Segment::label("Reduced")],
                usize::from(appearance.reduced_motion),
            )
            .on_change(|index, _, cx| change(cx, |look| look.reduced_motion = index == 1)),
        ))
}

/// A heading with a quieter detail beside it, to put a control under.
pub(super) fn section(label: &'static str, detail: impl Into<SharedString>, cx: &gpui::App) -> Div {
    div().flex_none().flex().flex_col().gap_2().child(
        div()
            .flex()
            .items_baseline()
            .gap_2()
            .child(heading(label, cx))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .type_style(type_scale::BODY_SMALL)
                    .text_color(Theme::of(cx).on_surface_variant)
                    .child(detail.into()),
            ),
    )
}

fn heading(label: &'static str, cx: &gpui::App) -> Div {
    div()
        .flex_none()
        .type_style(type_scale::LABEL_LARGE)
        .text_color(Theme::of(cx).on_surface)
        .child(label)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use gpui::{TestAppContext, VisualTestContext, size};

    use super::*;
    use crate::views::{
        RootView,
        testing::{click, fake_app},
    };

    #[test]
    fn every_mode_is_shown_as_chosen() {
        for system_is_dark in [true, false] {
            for mode in Mode::ALL {
                let mut appearance = Appearance::default();
                mode.apply(&mut appearance, system_is_dark);
                assert_eq!(Mode::of(&appearance), mode);
                let expected = match mode {
                    Mode::System => system_is_dark,
                    mode => mode == Mode::Dark,
                };
                assert_eq!(appearance.dark, expected, "{mode:?}");
            }
        }
    }

    #[gpui::test]
    fn choosing_an_engine_changes_the_app_config(cx: &mut TestAppContext) {
        let _app = cx.update(fake_app);
        // Without motion, nothing waits for a spring.
        cx.update(|cx| change(cx, |look| look.reduced_motion = true));
        let (_root, cx) = cx.add_window_view(RootView::new);
        let appearance =
            |cx: &mut VisualTestContext| cx.update(|_, cx| cx.global::<AppConfig>().appearance);
        cx.run_until_parked();
        assert!(cx.debug_bounds("modal-card").is_none());

        click("open-appearance", cx);
        click("Vibrant", cx);
        let engine = ColorEngine::Dynamic(SchemeVariant::Vibrant);
        assert_eq!(appearance(cx).engine, engine);

        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(cx.debug_bounds("modal-card").is_none());
        assert_eq!(appearance(cx).engine, engine, "closing keeps the choice");
    }

    #[gpui::test]
    fn the_desktop_theme_can_be_turned_on_and_off(cx: &mut TestAppContext) {
        let _app = cx.update(fake_app);
        cx.update(|cx| change(cx, |look| look.reduced_motion = true));
        let (_root, cx) = cx.add_window_view(RootView::new);
        let before = cx.update(|_, cx| (cx.global::<AppConfig>().appearance, *Theme::of(cx)));
        click("open-appearance", cx);
        assert!(
            cx.debug_bounds("desktop-theme").is_none(),
            "the desktop has none"
        );

        let theme = desktop_theme::testing::palette("#1a1b26");
        cx.update(|_, cx| desktop_theme::apply(theme, cx));
        cx.run_until_parked();
        click("desktop-theme", cx);
        cx.update(|_, cx| {
            assert_eq!(
                cx.global::<AppConfig>().appearance.desktop_theme,
                Some(theme)
            );
            assert_eq!(Theme::of(cx).surface, rgb(0x1a1b26).into());
        });
        assert!(cx.debug_bounds("Vibrant").is_none(), "nothing to choose");

        click("desktop-theme", cx);
        let after = cx.update(|_, cx| (cx.global::<AppConfig>().appearance, *Theme::of(cx)));
        assert_eq!(after, before);
        assert!(cx.debug_bounds("Vibrant").is_some());
    }

    #[gpui::test]
    fn the_colors_blend_until_they_match_the_new_engine(cx: &mut TestAppContext) {
        let _app = cx.update(fake_app);
        let engine = ColorEngine::Dynamic(SchemeVariant::Expressive);
        let primary = |cx: &mut TestAppContext| cx.update(|cx| Theme::of(cx).primary);
        let before = primary(cx);

        cx.update(|cx| change(cx, |look| look.engine = engine));
        assert_eq!(primary(cx), before, "it starts from the current colors");
        // The blend follows the real clock, its timer the simulated one.
        for _ in 0..50 {
            std::thread::sleep(Duration::from_millis(10));
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.run_until_parked();
        }
        let blended = primary(cx);
        // Without motion, the colors apply at once.
        cx.update(|cx| change(cx, |look| look.reduced_motion = true));
        assert_ne!(blended, before);
        assert_eq!(blended, primary(cx));
    }

    #[gpui::test]
    fn the_dialog_stays_inside_a_small_window(cx: &mut TestAppContext) {
        let _app = cx.update(fake_app);
        cx.update(|cx| change(cx, |look| look.reduced_motion = true));
        let (_root, cx) = cx.add_window_view(RootView::new);
        for height in [760., 500.] {
            cx.simulate_resize(size(px(800.), px(height)));
            cx.run_until_parked();
            if cx.debug_bounds("modal-card").is_none() {
                click("open-appearance", cx);
            }
            let card = cx.debug_bounds("modal-card").unwrap();
            assert!(card.top() >= px(0.) && card.bottom() <= px(height));
        }
    }
}
