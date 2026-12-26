use gpui::{
    App, Context, Div, Hsla, IntoElement, Pixels, Render, SharedString, Size, Window, div,
    prelude::*, px,
};
use monitor_core::{LoadAverage, SystemSnapshot};
use monitor_design::{
    Emblem, MorphingShape, SEAM, TabularNumbers, Theme, TypeScaleExt, corner, type_scale,
};

use super::{MACHINE_SHAPE, Section, body, machine_icon};
use crate::{
    format,
    hub::{Hub, TopicSubscription},
    views::page::adaptive,
};

/// What the computer is, for how long it has been on, and how much it has to do.
pub struct Overview {
    system: TopicSubscription<SystemSnapshot>,
}

impl Section for Overview {
    const NAME: &'static str = "Overview";
    const HAS_TITLE: bool = false;

    fn new(cx: &mut Context<Self>) -> Self {
        Self {
            system: cx.global::<Hub>().clone().subscribe(cx),
        }
    }

    fn height(&self, width: Pixels, _: &App) -> Pixels {
        if is_wide(width) {
            HERO_HEIGHT
        } else {
            HERO_HEIGHT + SEAM + TILE_HEIGHT
        }
    }
}

const HERO_HEIGHT: Pixels = px(184.);
/// Two of them are as tall as the hero.
const TILE_HEIGHT: Pixels = px(91.);

/// Whether the tiles fit next to the hero, and not only below it.
fn is_wide(width: Pixels) -> bool {
    width >= px(560.)
}

impl Overview {
    fn content(&mut self, size: Size<Pixels>, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let system = self.system.latest(cx);
        let system = system.as_deref();
        let is_wide = is_wide(size.width);
        let hero_width = if is_wide {
            size.width * (2. / 3.)
        } else {
            size.width
        };
        let (round, sharp) = (corner::XL, corner::XS);
        let scheme = Theme::of(cx);
        let uptime = tile(
            "On for",
            format::or_dash(
                system
                    .and_then(|system| system.uptime)
                    .map(format::duration),
            ),
            scheme.tertiary_container,
            scheme.on_tertiary_container,
        );
        let load = system.and_then(|system| system.load);
        let load = tile(
            // How long each of the three covers.
            if is_wide {
                "Load · 1, 5, 15 min"
            } else {
                "Load · 1 min"
            },
            load_text(load, is_wide),
            scheme.secondary_container,
            scheme.on_secondary_container,
        );
        let hero = hero(system, hero_width, cx);
        if is_wide {
            body::<Self>().flex_row().gap(SEAM).children([
                hero.flex_1().rounded_l(round).rounded_r(sharp),
                div()
                    .w(size.width / 3.)
                    .flex_none()
                    .flex()
                    .flex_col()
                    .gap(SEAM)
                    .child(uptime.rounded(sharp).rounded_tr(round))
                    .child(load.rounded(sharp).rounded_br(round)),
            ])
        } else {
            body::<Self>().gap(SEAM).children([
                hero.rounded_t(round).rounded_b(sharp),
                div()
                    .flex()
                    .gap(SEAM)
                    .child(uptime.flex_1().rounded(sharp).rounded_bl(round))
                    .child(load.flex_1().rounded(sharp).rounded_br(round)),
            ])
        }
    }
}

impl Render for Overview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        crate::views::testing::count_render("Overview");
        adaptive(cx, Self::content)
    }
}

/// The name of the computer and of what runs on it, next to a large emblem.
fn hero(system: Option<&SystemSnapshot>, width: Pixels, cx: &App) -> Div {
    /// In a narrower one, the emblem would leave too little room for the texts.
    const MIN_WIDTH_WITH_EMBLEM: Pixels = px(400.);
    const EMBLEM: Pixels = px(120.);
    /// Reaches over the edges, but not over the round corners: GPUI clips to a rectangle.
    const HALO: Pixels = px(212.);
    const PADDING: Pixels = px(24.);
    const FACT_HEIGHT: Pixels = px(28.);

    let scheme = Theme::of(cx);
    let text = scheme.on_primary_container;
    let known = |value: fn(&SystemSnapshot) -> Option<&String>| {
        let value = system.and_then(value);
        format::or_dash(value.map(|value| value.clone().into()))
    };
    let halo_offset = PADDING - (HALO - EMBLEM) / 2.;
    div()
        .relative()
        .h(HERO_HEIGHT)
        .min_w_0()
        .overflow_hidden()
        .bg(scheme.primary_container)
        .text_color(text)
        .when(width >= MIN_WIDTH_WITH_EMBLEM, |hero| {
            hero.child(
                div()
                    .absolute()
                    .right(halo_offset)
                    .top((HERO_HEIGHT - HALO) / 2.)
                    .child(MorphingShape::new(
                        "halo",
                        MACHINE_SHAPE,
                        HALO,
                        scheme.primary.opacity(0.16),
                    )),
            )
            .child(
                div()
                    .debug_selector(|| "system-hero-emblem".into())
                    .absolute()
                    .right(PADDING)
                    .top((HERO_HEIGHT - EMBLEM) / 2.)
                    .child(
                        Emblem::new("machine", machine_icon(system), MACHINE_SHAPE)
                            .size(EMBLEM)
                            .colors(scheme.primary, scheme.on_primary),
                    ),
            )
        })
        .child(
            div()
                .size_full()
                .p(PADDING)
                .when(width >= MIN_WIDTH_WITH_EMBLEM, |texts| {
                    texts.pr(PADDING * 2. + EMBLEM)
                })
                .flex()
                .flex_col()
                .justify_between()
                .child(
                    div()
                        .child(
                            div()
                                .truncate()
                                .type_emphasized(type_scale::DISPLAY_SMALL)
                                .child(known(|system| system.info.host_name.as_ref())),
                        )
                        .child(
                            div()
                                .truncate()
                                .type_style(type_scale::BODY_LARGE)
                                .child(known(|system| system.info.os.as_ref())),
                        ),
                )
                // Those that do not fit wrap out of sight, rather than all being cut short.
                .child(
                    div()
                        .h(FACT_HEIGHT)
                        .flex()
                        .flex_wrap()
                        .gap_2()
                        .overflow_hidden()
                        .children(system.map(facts).into_iter().flatten().map(|fact| {
                            div()
                                .flex_none()
                                .max_w_full()
                                .h(FACT_HEIGHT)
                                .truncate()
                                .px_3()
                                .py(px(6.))
                                .rounded_full()
                                .bg(text.opacity(0.1))
                                .type_style(type_scale::LABEL_MEDIUM)
                                .child(fact)
                        })),
                ),
        )
}

/// What runs on it, without what is unknown.
fn facts(system: &SystemSnapshot) -> Vec<SharedString> {
    let info = &system.info;
    let desktop = format::join([info.desktop.clone(), info.session.clone()]);
    let kernel = info.kernel.as_ref().map(|kernel| {
        // "7.3.9-300.fc45.x86_64": the distribution's own number follows the version.
        let version = kernel.split('-').next().unwrap_or(kernel);
        format!("Linux {version}").into()
    });
    [
        kernel,
        Some(desktop).filter(|desktop| !desktop.is_empty()),
        info.architecture.clone().map(SharedString::from),
    ]
    .into_iter()
    .flatten()
    .collect()
}

fn load_text(load: Option<LoadAverage>, all: bool) -> SharedString {
    format::or_dash(load.map(|load| {
        if all {
            format!("{:.1} · {:.1} · {:.1}", load.one, load.five, load.fifteen).into()
        } else {
            format!("{:.1}", load.one).into()
        }
    }))
}

fn tile(label: &'static str, value: SharedString, color: Hsla, on_color: Hsla) -> Div {
    div()
        .h(TILE_HEIGHT)
        .min_w_0()
        .px_5()
        .flex()
        .flex_col()
        .justify_center()
        .bg(color)
        .text_color(on_color)
        .child(
            div()
                .truncate()
                .type_style(type_scale::LABEL_LARGE)
                .child(label),
        )
        .child(
            div()
                .truncate()
                .type_emphasized(type_scale::HEADLINE_SMALL)
                .tabular_numbers()
                .child(value),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_unknown_is_not_shown_as_zero() {
        assert_eq!(load_text(None, true), "–");
        assert_eq!(
            facts(&SystemSnapshot::default()),
            Vec::<SharedString>::new()
        );
        let load = LoadAverage {
            one: 5.37,
            five: 3.63,
            fifteen: 0.,
        };
        assert_eq!(load_text(Some(load), true), "5.4 · 3.6 · 0.0");
        assert_eq!(load_text(Some(load), false), "5.4");
    }

    #[test]
    fn the_tiles_are_as_tall_as_the_hero() {
        assert_eq!(TILE_HEIGHT * 2. + SEAM, HERO_HEIGHT);
    }
}
