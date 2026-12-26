use crate::{ProgressBar, TabularNumbers};
use gpui::{
    App, ElementId, IntoElement, Pixels, RenderOnce, SharedString, Window, div, prelude::*, px,
};
use gpui_m3::{
    Theme,
    theme::type_scale::{BODY_SMALL, TypeScaleExt},
};

/// A label and a value over a [`ProgressBar`].
#[derive(IntoElement)]
pub struct MetricBar {
    id: ElementId,
    label: SharedString,
    detail: Option<SharedString>,
    value: SharedString,
    fraction: f32,
}

impl MetricBar {
    const GAP: Pixels = px(6.);
    /// Every bar is this tall, so that cached views can be sized to hold them.
    pub const HEIGHT: Pixels = px(30.);

    /// `fraction` goes from 0 to 1.
    pub fn new(
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        value: impl Into<SharedString>,
        fraction: f32,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            detail: None,
            value: value.into(),
            fraction,
        }
    }

    /// A quieter secondary reading, after the label.
    pub fn detail(mut self, detail: Option<SharedString>) -> Self {
        self.detail = detail;
        self
    }
}

impl RenderOnce for MetricBar {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let scheme = Theme::of(cx);
        div()
            .flex()
            .flex_col()
            .h(Self::HEIGHT)
            .gap(Self::GAP)
            .child(
                div()
                    .flex()
                    .gap_2()
                    .type_style(BODY_SMALL)
                    .tabular_numbers()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .flex()
                            .gap_2()
                            .text_color(scheme.on_surface_variant)
                            // The detail is cut short first, and the label only if it alone is too long.
                            .child(
                                div()
                                    .debug_selector(|| "metric-label".into())
                                    .flex_none()
                                    .max_w_full()
                                    .truncate()
                                    .child(self.label),
                            )
                            .children(self.detail.map(|detail| {
                                div().min_w_0().truncate().opacity(0.7).child(detail)
                            })),
                    )
                    .child(
                        div()
                            .debug_selector(|| "metric-value".into())
                            .flex_none()
                            .child(self.value),
                    ),
            )
            .child(ProgressBar::new(self.id, self.fraction))
    }
}

#[cfg(test)]
mod tests {
    use gpui::{Context, Render, TestAppContext};

    use super::*;

    struct Bar {
        label: &'static str,
        detail: Option<SharedString>,
    }

    impl Render for Bar {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let bar = MetricBar::new("bar", self.label, "3.8 of 3.8 GiB", 1.);
            div().w(px(200.)).child(bar.detail(self.detail.clone()))
        }
    }

    #[gpui::test]
    fn a_long_label_leaves_room_for_the_value(cx: &mut TestAppContext) {
        cx.update(crate::init);
        for detail in [None, Some("btrfs".into())] {
            for label in ["/", "/run/media/someone/a disk with a really long name"] {
                let detail = detail.clone();
                let (_, cx) = cx.add_window_view(|_, _| Bar { label, detail });
                let label = cx.debug_bounds("metric-label").unwrap();
                let value = cx.debug_bounds("metric-value").unwrap();
                assert!(label.size.width > px(0.));
                assert!(label.right() <= value.left(), "{label:?} {value:?}");
                assert!(value.right() <= px(200.));
            }
        }
    }
}
