//! What a chart says about the moment under the pointer.

use gpui::{
    Anchor, App, Bounds, Hsla, IntoElement, Pixels, Point, RenderOnce, SharedString, Window,
    anchored, deferred, div, point, prelude::*, px,
};
use gpui_m3::{
    Theme, corner,
    theme::type_scale::{self, TypeScaleExt},
};

use crate::TabularNumbers;

/// Where the pointer is over a chart, and where the chart was last drawn. Both are in the window.
#[derive(Debug, Default)]
pub(crate) struct Hover {
    pub pointer: Option<Point<Pixels>>,
    pub plot: Bounds<Pixels>,
}

/// One value of a [`Readout`].
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Reading {
    pub color: Hsla,
    pub name: SharedString,
    pub value: SharedString,
    /// Orders those that are too many to show all.
    pub height: f32,
}

/// A card beside the pointer. It is not in the way of it, so what is below can still be clicked.
#[derive(IntoElement)]
pub(crate) struct Readout {
    /// What it is about, as in the window.
    pub at: Point<Pixels>,
    pub chart: Bounds<Pixels>,
    pub time: SharedString,
    pub readings: Vec<Reading>,
}

impl Readout {
    const DISTANCE: Pixels = px(12.);
    const MOST: usize = 8;

    /// The highest ones, and how many more there are. If all fit, they stay in their order.
    fn highest(mut readings: Vec<Reading>) -> (Vec<Reading>, usize) {
        let more = readings.len().saturating_sub(Self::MOST);
        if more > 0 {
            readings.sort_by(|a, b| b.height.total_cmp(&a.height));
            readings.truncate(Self::MOST);
        }
        (readings, more)
    }
}

impl RenderOnce for Readout {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let scheme = *Theme::of(cx);
        // On the side with more room, so that it hides neither the spot nor much of the chart.
        let is_right = self.at.x > self.chart.center().x;
        let (anchor, distance) = if is_right {
            (Anchor::TopRight, -Self::DISTANCE)
        } else {
            (Anchor::TopLeft, Self::DISTANCE)
        };
        let (readings, more) = Self::highest(self.readings);
        let is_empty = readings.is_empty();
        let rows = readings.into_iter().map(|reading| {
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(div().flex_none().size_2().rounded_full().bg(reading.color))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_color(scheme.on_surface_variant)
                        .child(reading.name),
                )
                .child(div().flex_none().child(reading.value))
        });
        let quiet = |text: String| div().text_color(scheme.on_surface_variant).child(text);
        let card = div()
            .debug_selector(|| "readout".into())
            .min_w(px(120.))
            .max_w(px(280.))
            .px_3()
            .py_2()
            .flex()
            .flex_col()
            .gap_1()
            .rounded(corner::M)
            .bg(scheme.surface_container_high)
            .border_1()
            .border_color(scheme.outline_variant)
            .shadow_md()
            .type_style(type_scale::BODY_SMALL)
            .tabular_numbers()
            .whitespace_nowrap()
            .text_color(scheme.on_surface)
            .child(
                div()
                    .type_emphasized(type_scale::LABEL_MEDIUM)
                    .child(self.time),
            )
            .children(rows)
            .when(is_empty, |card| card.child(quiet("No data".into())))
            .when(more > 0, |card| card.child(quiet(format!("+{more} more"))));
        deferred(
            anchored()
                .position(point(self.at.x + distance, self.at.y))
                .anchor(anchor)
                .snap_to_window_with_margin(px(8.))
                .child(card),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn many_readings_are_the_highest_and_a_count() {
        let reading = |height: usize| Reading {
            color: Hsla::default(),
            name: height.to_string().into(),
            value: "".into(),
            height: height as f32,
        };
        let names = |readings: &[Reading]| -> Vec<String> {
            readings.iter().map(|it| it.name.to_string()).collect()
        };
        let (few, more) = Readout::highest([2, 9, 4].map(reading).into());
        assert_eq!((names(&few), more), (names(&[2, 9, 4].map(reading)), 0));
        let (many, more) = Readout::highest((0..32).map(reading).collect());
        assert_eq!((names(&many)[0].as_str(), many.len(), more), ("31", 8, 24));
    }
}
