use gpui::{
    App, Hsla, InteractiveElement, IntoElement, ParentElement, Pixels, RenderOnce, Styled, Window,
    div, px, relative,
};

use crate::ProgressBar;

/// A bar divided into colored parts of a whole.
///
/// It jumps to new values: its parts are read against a legend, and not watched like a
/// [`ProgressBar`].
#[derive(IntoElement)]
pub struct StackedBar {
    parts: Vec<(f32, Hsla)>,
}

impl StackedBar {
    const GAP: Pixels = px(2.);

    /// The size of each part, from 0 to 1, and its color. They should add up to 1.
    pub fn new(parts: impl IntoIterator<Item = (f32, Hsla)>) -> Self {
        Self {
            parts: parts.into_iter().collect(),
        }
    }
}

impl RenderOnce for StackedBar {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        div()
            .debug_selector(|| "stacked-bar".into())
            .flex()
            .w_full()
            .h(ProgressBar::HEIGHT)
            .gap(Self::GAP)
            .rounded_full()
            .overflow_hidden()
            .children(
                self.parts
                    .into_iter()
                    .filter(|(fraction, _)| *fraction > 0.)
                    // The parts shrink in proportion to make room for the gaps.
                    .map(|(fraction, color)| {
                        div()
                            .h_full()
                            .min_w_0()
                            .w(relative(fraction))
                            .rounded(px(2.))
                            .bg(color)
                    }),
            )
    }
}
