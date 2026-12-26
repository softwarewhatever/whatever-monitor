use gpui::{
    AnyElement, App, BoxShadow, CursorStyle, Decorations, IntoElement, MouseButton, Pixels,
    RenderOnce, ResizeEdge, Size, Tiling, Window, black, div, prelude::*, px,
};
use gpui_m3::Theme;

/// Space around the window for its shadow, which also serves to grab its edges.
const INSET: Pixels = px(12.);
/// How far from a corner still resizes both ways.
const CORNER: Pixels = px(24.);
const RADIUS: Pixels = px(16.);

/// The window's own outline, for desktops that leave it to the app: rounded corners, a shadow, and
/// edges to resize it by. Elsewhere it is just the background.
///
/// Must be the root element, in a window with a transparent background.
#[derive(IntoElement)]
pub struct WindowFrame {
    content: AnyElement,
}

impl WindowFrame {
    pub fn new(content: impl IntoElement) -> Self {
        Self {
            content: content.into_any_element(),
        }
    }

    /// The size of the window without its shadow. Use it in place of `Window::viewport_size`.
    pub fn content_size(window: &Window) -> Size<Pixels> {
        let mut size = window.viewport_size();
        if let Decorations::Client { tiling } = window.window_decorations() {
            let inset = |tiled: bool| if tiled { px(0.) } else { INSET };
            size.width -= inset(tiling.left) + inset(tiling.right);
            size.height -= inset(tiling.top) + inset(tiling.bottom);
        }
        size
    }
}

impl RenderOnce for WindowFrame {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let scheme = Theme::of(cx);
        let surface = div()
            .size_full()
            .overflow_hidden()
            .bg(scheme.surface_container_low)
            .child(self.content);

        let Decorations::Client { tiling } = window.window_decorations() else {
            return surface;
        };
        window.set_client_inset(INSET);
        let Tiling {
            top,
            left,
            right,
            bottom,
        } = tiling;

        div()
            .relative()
            .size_full()
            .when(!top, |frame| frame.pt(INSET))
            .when(!bottom, |frame| frame.pb(INSET))
            .when(!left, |frame| frame.pl(INSET))
            .when(!right, |frame| frame.pr(INSET))
            .children(resize_handles(tiling))
            .child(
                surface
                    // Covers the inner part of the handles.
                    .occlude()
                    .border_color(scheme.outline_variant)
                    .when(!top, |surface| surface.border_t_1())
                    .when(!bottom, |surface| surface.border_b_1())
                    .when(!left, |surface| surface.border_l_1())
                    .when(!right, |surface| surface.border_r_1())
                    .map(|surface| round_like_window(surface, window))
                    .when(!tiling.is_tiled(), |surface| {
                        surface.shadow(vec![
                            BoxShadow::new(px(0.), px(2.), black().opacity(0.45))
                                .blur_radius(INSET * 0.7),
                        ])
                    }),
            )
    }
}

/// Rounds the corners that the window itself has rounded. For anything drawn up to its edges, since
/// GPUI does not clip to rounded corners.
pub(crate) fn round_like_window<E: Styled>(element: E, window: &Window) -> E {
    let Decorations::Client { tiling } = window.window_decorations() else {
        return element;
    };
    let Tiling {
        top,
        left,
        right,
        bottom,
    } = tiling;
    let radius = |tiled: bool| if tiled { px(0.) } else { RADIUS };
    element
        .rounded_tl(radius(top || left))
        .rounded_tr(radius(top || right))
        .rounded_bl(radius(bottom || left))
        .rounded_br(radius(bottom || right))
}

/// Strips along the edges that are not tiled, then the corners on top of them.
fn resize_handles(tiling: Tiling) -> impl Iterator<Item = impl IntoElement> {
    use ResizeEdge::*;
    [
        Top,
        Bottom,
        Left,
        Right,
        TopLeft,
        TopRight,
        BottomLeft,
        BottomRight,
    ]
    .into_iter()
    .filter(move |edge| match edge {
        Top => !tiling.top,
        Bottom => !tiling.bottom,
        Left => !tiling.left,
        Right => !tiling.right,
        TopLeft => !(tiling.top || tiling.left),
        TopRight => !(tiling.top || tiling.right),
        BottomLeft => !(tiling.bottom || tiling.left),
        BottomRight => !(tiling.bottom || tiling.right),
    })
    .map(|edge| {
        let handle = div().absolute().occlude();
        let handle = match edge {
            Top => handle.top_0().w_full().h(INSET),
            Bottom => handle.bottom_0().w_full().h(INSET),
            Left => handle.left_0().h_full().w(INSET),
            Right => handle.right_0().h_full().w(INSET),
            TopLeft => handle.top_0().left_0().size(CORNER),
            TopRight => handle.top_0().right_0().size(CORNER),
            BottomLeft => handle.bottom_0().left_0().size(CORNER),
            BottomRight => handle.bottom_0().right_0().size(CORNER),
        };
        handle
            .cursor(match edge {
                Top | Bottom => CursorStyle::ResizeUpDown,
                Left | Right => CursorStyle::ResizeLeftRight,
                TopLeft | BottomRight => CursorStyle::ResizeUpLeftDownRight,
                TopRight | BottomLeft => CursorStyle::ResizeUpRightDownLeft,
            })
            .on_mouse_down(MouseButton::Left, move |_, window, _| {
                window.start_window_resize(edge);
            })
    })
}
