use std::rc::Rc;

use gpui::{
    AnyElement, App, ElementId, IntoElement, MouseButton, ParentElement, Pixels, RenderOnce,
    SharedString, Window, div, prelude::*, px,
};
use gpui_m3::{
    Spring, Theme, corner,
    motion::{entrance, key},
    theme::{
        Elevation, alpha,
        type_scale::{self, TypeScaleExt},
    },
};

use crate::{WindowFrame, window_frame::round_like_window};

type OnDismiss = Rc<dyn Fn(&mut Window, &mut App)>;

/// A dialog over the rest of the window. Must be a child of the element that fills the window.
///
/// `gpui-m3` has a `Dialog`, but it also covers the window's transparent shadow.
#[derive(IntoElement)]
pub struct Modal {
    id: ElementId,
    title: SharedString,
    emblem: Option<AnyElement>,
    width: Pixels,
    presence: f32,
    children: Vec<AnyElement>,
    actions: Vec<AnyElement>,
    on_dismiss: OnDismiss,
}

impl Modal {
    const PADDING: Pixels = px(24.);
    /// Between the dialog and the window's edges, at least.
    const MARGIN: Pixels = px(24.);
    const SCRIM_OPACITY: f32 = 0.32;
    /// How far it rises when it appears.
    const RISE: Pixels = px(18.);

    /// `on_dismiss` runs on a click outside.
    pub fn new(
        id: impl Into<ElementId>,
        title: impl Into<SharedString>,
        on_dismiss: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            emblem: None,
            width: px(400.),
            presence: 1.,
            children: Vec::new(),
            actions: Vec::new(),
            on_dismiss: Rc::new(on_dismiss),
        }
    }

    pub fn width(mut self, width: Pixels) -> Self {
        self.width = width;
        self
    }

    /// What is shown before the title, such as an `Emblem`.
    pub fn emblem(mut self, emblem: impl IntoElement) -> Self {
        self.emblem = Some(emblem.into_any_element());
        self
    }

    /// From 1 (shown) to 0 (gone), as `gpui-m3`'s `presence` returns it while a dialog leaves.
    pub fn presence(mut self, presence: f32) -> Self {
        self.presence = presence;
        self
    }

    /// A button in the row at the bottom.
    pub fn action(mut self, action: impl IntoElement) -> Self {
        self.actions.push(action.into_any_element());
        self
    }
}

impl ParentElement for Modal {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl RenderOnce for Modal {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let scheme = *Theme::of(cx);
        let fade = entrance(key(&self.id, "fade"), Spring::EFFECTS, 0., window, cx).clamp(0., 1.);
        let rise = entrance(key(&self.id, "rise"), Spring::SPATIAL, 0., window, cx);
        let available = WindowFrame::content_size(window);
        let on_dismiss = self.on_dismiss;

        let card = div()
            .id(key(&self.id, "card"))
            .debug_selector(|| "modal-card".into())
            .relative()
            .top(Self::RISE * (1. - rise))
            .w(self.width)
            .max_w(available.width - Self::MARGIN * 2.)
            .max_h(available.height - Self::MARGIN * 2.)
            .flex()
            .flex_col()
            .gap_4()
            .p(Self::PADDING)
            .rounded(corner::XL)
            .bg(scheme.surface_container_high)
            .shadow(Elevation::Level5.shadow(&scheme))
            // Only clicks outside dismiss it.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap_3()
                    .children(self.emblem)
                    .type_style(type_scale::HEADLINE_SMALL)
                    .text_color(scheme.on_surface)
                    .child(self.title),
            )
            .child(
                // Scrolls if the window is too short for it.
                div()
                    .id(key(&self.id, "content"))
                    .debug_selector(|| "modal-content".into())
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .children(self.children),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .children(self.actions),
            );

        let scrim = div()
            .id(self.id)
            .absolute()
            .inset_0()
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .opacity(fade * self.presence)
            .bg(alpha(scheme.scrim, Self::SCRIM_OPACITY))
            .on_click(move |_, window, cx| on_dismiss(window, cx))
            .child(card);
        round_like_window(scrim, window)
    }
}
