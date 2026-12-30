use gpui::{
    App, ElementId, Hsla, IntoElement, Pixels, RenderOnce, SharedString, Window, div,
    pattern_slash, prelude::*, px, relative,
};
use gpui_m3::{
    Tooltip,
    theme::{
        alpha,
        type_scale::{self, TypeScaleExt},
    },
};

use crate::TabularNumbers;

/// What a [`BarChart`] shows in one place: a bar for each series, side by side.
#[derive(Debug, Clone)]
pub struct BarGroup {
    /// Below it, if there is room.
    pub label: SharedString,
    /// What it says under the pointer.
    pub description: SharedString,
    /// One for each series, from 0 to 1. `None` if nothing was measured, which is hatched, so that
    /// it does not look like zero.
    pub values: Option<Vec<f32>>,
}

/// Amounts over long periods, such as days, oldest first. It does not move, so it needs no
/// animation. Give it a definite size.
#[derive(IntoElement)]
pub struct BarChart {
    id: ElementId,
    width: Pixels,
    groups: Vec<BarGroup>,
    colors: Vec<Hsla>,
    foreground: Hsla,
    marks: Vec<SharedString>,
    is_stacked: bool,
}

impl BarChart {
    /// Fits "1.5 GiB".
    const GUTTER: Pixels = px(56.);
    const RULER: Pixels = px(20.);
    /// Fits "Dec 20", with some space around it.
    const MIN_LABEL_WIDTH: Pixels = px(48.);
    const LINE_OPACITY: f32 = 0.16;
    /// Fainter than the bars by far, since it says that there is nothing to see.
    const HATCH_OPACITY: f32 = 0.12;
    /// So that a little is not mistaken for nothing.
    const MIN_BAR: Pixels = px(2.);

    /// `width` is all it gets. `colors` has one for each series, and `foreground` is for the labels.
    pub fn new(
        id: impl Into<ElementId>,
        width: Pixels,
        groups: impl IntoIterator<Item = BarGroup>,
        colors: impl IntoIterator<Item = Hsla>,
        foreground: Hsla,
    ) -> Self {
        Self {
            id: id.into(),
            width,
            groups: groups.into_iter().collect(),
            colors: colors.into_iter().collect(),
            foreground,
            marks: Vec::new(),
            is_stacked: false,
        }
    }

    /// Puts the bars of a group on top of each other. Their values must then add up to 1 at most.
    pub fn stacked(mut self, is_stacked: bool) -> Self {
        self.is_stacked = is_stacked;
        self
    }

    /// Lines behind the bars, at the same distance from each other, from the bottom to the top.
    pub fn marks(mut self, marks: impl IntoIterator<Item = SharedString>) -> Self {
        self.marks = marks.into_iter().collect();
        self
    }
}

/// How many groups share a label, for all labels to have room.
fn label_every(count: usize, width: Pixels) -> usize {
    let fitting = ((width / BarChart::MIN_LABEL_WIDTH) as usize).max(1);
    count.div_ceil(fitting).max(1)
}

impl RenderOnce for BarChart {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let plot_width = (self.width - Self::GUTTER).max(px(0.));
        let count = self.groups.len();
        let every = label_every(count, plot_width);
        let line = alpha(self.foreground, Self::LINE_OPACITY);
        let hatch = alpha(self.foreground, Self::HATCH_OPACITY);
        let gap = if plot_width / count.max(1) as f32 > px(12.) {
            px(4.)
        } else {
            px(2.)
        };

        let steps = self.marks.len().saturating_sub(1).max(1);
        let marks = self.marks.into_iter().enumerate().map(|(index, mark)| {
            div()
                .absolute()
                .left_0()
                .right_0()
                .bottom(relative(index as f32 / steps as f32))
                .h(px(1.))
                .bg(line)
                .child(
                    div()
                        .absolute()
                        .left(-Self::GUTTER)
                        .top(px(-8.))
                        .w(Self::GUTTER - px(8.))
                        .text_right()
                        .whitespace_nowrap()
                        .child(mark),
                )
        });
        let labels: Vec<_> = self
            .groups
            .iter()
            .map(|group| group.label.clone())
            .collect();
        let colors = self.colors;
        let is_stacked = self.is_stacked;
        let groups = self.groups.into_iter().enumerate().map(|(index, group)| {
            let is_known = group.values.is_some();
            let bars = group.values.into_iter().flatten().zip(colors.clone());
            div()
                .id(("group", index))
                .debug_selector(|| format!("bar-{index}"))
                .flex_1()
                .min_w_0()
                .h_full()
                .px(gap / 2.)
                .rounded(px(4.))
                .hover(|style| style.bg(line))
                .tooltip(Tooltip::text(group.description))
                .child(
                    div()
                        .size_full()
                        .flex()
                        // The first one is at the bottom.
                        .map(|group| match is_stacked {
                            true => group.flex_col_reverse(),
                            false => group.items_end().gap(px(1.)),
                        })
                        .when(!is_known, |group| group.bg(pattern_slash(hatch, 1., 6.)))
                        .children(bars.map(|(value, color)| {
                            let value = value.clamp(0., 1.);
                            div()
                                .map(|bar| match is_stacked {
                                    true => bar.w_full().flex_none(),
                                    false => bar.flex_1().min_w_0(),
                                })
                                .h(relative(value))
                                .when(value > 0., |bar| bar.min_h(Self::MIN_BAR))
                                .rounded_t(px(3.))
                                .bg(color)
                        })),
                )
        });
        // From the last one, which matters the most.
        let labels = labels.into_iter().enumerate().map(|(index, label)| {
            let is_shown = (count - 1 - index).is_multiple_of(every);
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .justify_center()
                .children(is_shown.then(|| div().flex_none().whitespace_nowrap().child(label)))
        });

        div()
            .id(self.id)
            .size_full()
            .flex()
            .flex_col()
            // Half of the top label.
            .pt_2()
            .pl(Self::GUTTER)
            .type_style(type_scale::LABEL_SMALL)
            .tabular_numbers()
            .text_color(self.foreground)
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .children(marks)
                    .child(div().size_full().flex().children(groups)),
            )
            .child(
                div()
                    .flex_none()
                    .h(Self::RULER)
                    .flex()
                    .items_end()
                    .children(labels),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_do_not_overlap() {
        assert_eq!(label_every(12, px(800.)), 1);
        assert_eq!(label_every(30, px(800.)), 2);
        assert_eq!(label_every(30, px(200.)), 8);
        assert_eq!(label_every(30, px(0.)), 30);
        assert_eq!(label_every(0, px(200.)), 1);
    }
}
