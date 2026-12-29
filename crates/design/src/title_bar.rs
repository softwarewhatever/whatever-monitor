use gpui::{
    AnyView, Context, Decorations, IntoElement, MouseButton, Pixels, Render, SharedString,
    Subscription, Window, WindowButton, WindowButtonLayout, div, prelude::*, px,
};
use gpui_m3::{
    Icon, IconButton, Theme, corner,
    theme::type_scale::{self, TypeScaleExt},
};

use crate::{NavRail, assets};

/// The window's title and buttons. Drags the window, maximizes it on a double click, and opens the
/// desktop's window menu on a right click.
///
/// `gpui-m3` has a `TopAppBar`, but it is 64 px tall and meant for a page's actions.
pub struct TitleBar {
    title: SharedString,
    /// Beside the buttons.
    extra: Option<AnyView>,
    /// Pressed, but not moved yet: only moving starts a drag, so that double clicks still arrive.
    pressed: bool,
    _subscriptions: [Subscription; 2],
}

impl TitleBar {
    pub const HEIGHT: Pixels = px(48.);

    pub fn new(
        title: impl Into<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            title: title.into(),
            extra: None,
            pressed: false,
            _subscriptions: [
                cx.observe_window_activation(window, |_, _, cx| cx.notify()),
                cx.observe_button_layout_changed(window, |_, _, cx| cx.notify()),
            ],
        }
    }

    /// Something to show beside the buttons. It cannot be used to drag the window.
    pub fn with_extra(mut self, extra: impl Into<AnyView>) -> Self {
        self.extra = Some(extra.into());
        self
    }

    /// Whether the desktop leaves the title bar to the app.
    pub fn is_needed(window: &Window) -> bool {
        matches!(window.window_decorations(), Decorations::Client { .. })
    }
}

impl Render for TitleBar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let scheme = *Theme::of(cx);
        let layout = cx
            .button_layout()
            .unwrap_or_else(WindowButtonLayout::linux_default);
        let has_left_buttons = layout.left.iter().any(Option::is_some);
        // Like the desktop's own title bars, dimmed while another window is in use.
        let title_color = if window.is_window_active() {
            scheme.on_surface
        } else {
            scheme.on_surface_variant
        };

        div()
            .id("title-bar")
            .size_full()
            .flex()
            .items_center()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, _| this.pressed = true),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, _| this.pressed = false),
            )
            .on_mouse_down_out(cx.listener(|this, _, _, _| this.pressed = false))
            .on_mouse_move(
                cx.listener(|this, event: &gpui::MouseMoveEvent, window, _| {
                    if std::mem::take(&mut this.pressed) && event.dragging() {
                        window.start_window_move();
                    }
                }),
            )
            .on_mouse_down(MouseButton::Right, |event, window, _| {
                window.show_window_menu(event.position);
            })
            .on_click(|event, window, _| {
                if event.click_count() == 2 {
                    window.zoom_window();
                }
            })
            .child(
                // As wide as the collapsed rail, so that the title lines up with the page, or with
                // the labels of the expanded one.
                div()
                    .min_w(NavRail::WIDTH)
                    .flex()
                    .flex_none()
                    .justify_center()
                    .child(if has_left_buttons {
                        buttons(&layout.left, window).into_any_element()
                    } else {
                        div()
                            .size(px(32.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(corner::M)
                            .bg(scheme.primary_container)
                            .child(
                                Icon::new("gauge")
                                    .size(px(18.))
                                    .color(scheme.on_primary_container),
                            )
                            .into_any_element()
                    }),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .type_emphasized(type_scale::TITLE_MEDIUM)
                    .text_color(title_color)
                    .child(self.title.clone()),
            )
            .children(self.extra.clone().map(|extra| {
                div()
                    .flex_none()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(extra)
            }))
            .child(buttons(&layout.right, window))
    }
}

/// One side's buttons, in the order the desktop is configured to have them.
fn buttons(side: &[Option<WindowButton>], window: &Window) -> impl IntoElement + use<> {
    let supported = window.window_controls();
    let maximized = window.is_maximized();
    div()
        .flex()
        .flex_none()
        .gap_1()
        .px_2()
        // Pressing a button must not drag the window.
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .children(side.iter().flatten().filter_map(move |button| {
            let id = button.id();
            let button = match button {
                WindowButton::Minimize if supported.minimize => {
                    IconButton::new(id, assets::MINIMIZE)
                        .tooltip("Minimize")
                        .on_click(|_, window, _| window.minimize_window())
                }
                WindowButton::Maximize if supported.maximize => {
                    let (icon, label) = if maximized {
                        (assets::RESTORE, "Restore")
                    } else {
                        (assets::MAXIMIZE, "Maximize")
                    };
                    IconButton::new(id, icon)
                        .icon_swap(true)
                        .tooltip(label)
                        .on_click(|_, window, _| window.zoom_window())
                }
                WindowButton::Close => IconButton::new(id, "x")
                    .tonal()
                    .tooltip("Close")
                    .on_click(|_, window, _| window.remove_window()),
                _ => return None,
            };
            Some(button.size(px(32.)).hover_morph(true))
        }))
}
