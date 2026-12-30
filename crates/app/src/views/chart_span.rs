//! Chooses how much time the charts show, all of them at once.

use gpui::{
    App, Context, Div, IntoElement, Pixels, Render, SharedString, Subscription, Window, div,
    prelude::*, px,
};
use monitor_core::ChartSpan;
use monitor_design::{Icon, IconButton, NavRail, Slider, Theme, TypeScaleExt, type_scale};

use super::amount;
use crate::config::AppConfig;

/// At the sides of the slider in the sidebar.
const PADDING: Pixels = px(20.);

/// "6 h"
fn label(span: ChartSpan) -> SharedString {
    let slot = span.slot().map_or(1, |slot| slot.as_secs() as usize);
    amount::age(slot * monitor_core::LongCharts::LEN)
}

fn shown(cx: &App) -> (ChartSpan, usize) {
    let span = cx.global::<AppConfig>().chart_span;
    let index = ChartSpan::ALL.iter().position(|it| *it == span);
    (span, index.unwrap_or_default())
}

/// Its stops are as far apart as each other, although the spans are not.
fn slider(cx: &App) -> Slider {
    let (_, index) = shown(cx);
    let last = ChartSpan::ALL.len() - 1;
    Slider::new("chart-span", index as f32, 0. ..=last as f32)
        .step(1.)
        .ticks(last)
        .on_change(move |index, _, cx| {
            let span = ChartSpan::ALL[(index.round() as usize).min(last)];
            // While it is dragged, it is mostly the same one.
            if cx.global::<AppConfig>().chart_span != span {
                AppConfig::update(cx, |app| app.chart_span = span);
            }
        })
}

/// The slider in the title bar.
pub struct ChartSpanBar {
    _config: Subscription,
}

impl ChartSpanBar {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            _config: cx.observe_global::<AppConfig>(|_, cx| cx.notify()),
        }
    }
}

impl Render for ChartSpanBar {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let scheme = Theme::of(cx);
        div()
            .debug_selector(|| "chart-span".into())
            .flex()
            .items_center()
            .gap_2()
            .text_color(scheme.on_surface_variant)
            .type_style(type_scale::LABEL_MEDIUM)
            .child(
                Icon::new("history")
                    .size(px(16.))
                    .color(scheme.on_surface_variant),
            )
            .child(slider(cx).width(px(132.)))
            // Fits "15 min", so that the slider stays where it is.
            .child(div().w(px(40.)).child(label(shown(cx).0)))
    }
}

/// The same in the sidebar, for when the desktop draws the title bar. Collapsed, there is only room
/// for a button that goes on to the next span.
pub fn in_sidebar(expanded: bool, cx: &App) -> Div {
    let (span, index) = shown(cx);
    let quiet = div()
        .type_style(type_scale::LABEL_MEDIUM)
        .text_color(Theme::of(cx).on_surface_variant);
    let area = div()
        .debug_selector(|| "chart-span".into())
        .flex()
        .flex_col();
    if expanded {
        let texts = quiet
            .flex()
            .justify_between()
            .child("Charts show")
            .child(label(span));
        let width = NavRail::EXPANDED_WIDTH - PADDING * 2.;
        return area.px(PADDING).child(texts).child(slider(cx).width(width));
    }
    let next = ChartSpan::ALL[(index + 1) % ChartSpan::ALL.len()];
    let button = IconButton::new("next-chart-span", "history")
        .tooltip(format!("Charts show {}", label(span)))
        .on_click(move |_, _, cx| AppConfig::update(cx, |app| app.chart_span = next));
    area.items_center()
        .gap_1()
        .child(button)
        .child(quiet.child(label(span)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spans_are_called_by_their_length() {
        assert_eq!(
            ChartSpan::ALL.map(label),
            ["1 min", "5 min", "15 min", "1 h", "6 h", "24 h"]
        );
    }
}
