use std::rc::Rc;

use gpui::{
    Anchor, AnyElement, App, ClickEvent, Div, ElementId, FocusHandle, Hsla, IntoElement,
    KeyDownEvent, Pixels, Point, RenderOnce, SharedString, Window, div, prelude::*, px,
};
use gpui_m3::{
    Checkbox, Icon, Menu, MenuItem, Theme, Tooltip, context_menu,
    theme::{
        corner,
        type_scale::{self, TypeScaleExt},
    },
};

use crate::{ChartClass, ChartStyle};

/// Keeps the backgrounds of selected lines apart.
const GAP: Pixels = px(4.);

type Handler = Rc<dyn Fn(&mut App)>;
type OnStyle = Rc<dyn Fn(ChartStyle, &mut App)>;

/// One line of a [`ClickMenu`].
pub struct Choice {
    label: SharedString,
    color: Option<Hsla>,
    selected: bool,
    on_click: Handler,
    /// Whether it has a checkbox and leaves the menu open.
    is_toggle: bool,
}

impl Choice {
    /// One of several that exclude each other. `choose` replaces whatever was selected with this.
    pub fn new(
        label: impl Into<SharedString>,
        selected: bool,
        choose: impl Fn(&mut App) + 'static,
    ) -> Self {
        Self {
            label: label.into(),
            color: None,
            selected,
            on_click: Rc::new(choose),
            is_toggle: false,
        }
    }

    /// One of several that can be shown together, with a checkbox. `toggle` adds or removes it.
    pub fn toggle(
        label: impl Into<SharedString>,
        selected: bool,
        toggle: impl Fn(&mut App) + 'static,
    ) -> Self {
        Self {
            is_toggle: true,
            ..Self::new(label, selected, toggle)
        }
    }

    /// The color that stands for it in what the menu is for.
    pub fn color(mut self, color: Option<Hsla>) -> Self {
        self.color = color;
        self
    }
}

/// Content that opens a menu wherever it is clicked, to choose what it shows.
///
/// Choosing something closes the menu. A [`Choice::toggle`] leaves it open, so that several can be
/// combined.
#[derive(IntoElement)]
pub struct ClickMenu {
    id: SharedString,
    content: AnyElement,
    choices: Vec<Choice>,
    styles: Option<(ChartClass, ChartStyle, OnStyle)>,
}

struct State {
    /// Where it was clicked.
    open: Option<Point<Pixels>>,
    /// Whether the button went down with the menu open. That already closes it, and the click that
    /// follows must not open it again.
    is_closing: bool,
    focus: FocusHandle,
}

impl ClickMenu {
    pub fn new(
        id: impl Into<SharedString>,
        content: impl IntoElement,
        choices: impl IntoIterator<Item = Choice>,
    ) -> Self {
        Self {
            id: id.into(),
            content: content.into_any_element(),
            choices: choices.into_iter().collect(),
            styles: None,
        }
    }

    /// Also offers how the chart is drawn, first. The menu stays open, to try several.
    pub fn styles(
        mut self,
        class: ChartClass,
        selected: ChartStyle,
        choose: impl Fn(ChartStyle, &mut App) + 'static,
    ) -> Self {
        self.styles = Some((class, class.resolve(selected), Rc::new(choose)));
        self
    }
}

impl RenderOnce for ClickMenu {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self {
            id,
            content,
            choices,
            styles,
        } = self;
        let state = window.use_keyed_state(
            ElementId::from(SharedString::from(format!("{id}-menu"))),
            cx,
            |_, cx| State {
                open: None,
                is_closing: false,
                focus: cx.focus_handle(),
            },
        );
        let close = {
            let state = state.clone();
            move |cx: &mut App| {
                state.update(cx, |state, cx| {
                    state.open = None;
                    cx.notify();
                });
            }
        };

        let menu = state.read(cx).open.map(|position| {
            let menu = Menu::new("menu").width(252.).origin(Anchor::TopLeft);
            let menu = match styles {
                Some((class, selected, choose)) => {
                    let row = {
                        let (name, tiles) =
                            style_parts(class, selected, cx, move |style, cx| choose(style, cx));
                        div()
                            .px_2()
                            .py_1()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(name.px_1())
                            .child(tiles)
                    };
                    let menu = menu.item(row);
                    if choices.is_empty() {
                        menu
                    } else {
                        menu.separator()
                    }
                }
                None => menu,
            };
            let menu = choices
                .into_iter()
                .enumerate()
                .fold(menu, |menu, (index, choice)| {
                    menu.item(row(index, choice, close.clone()))
                });
            let close = close.clone();
            context_menu(
                position,
                div()
                    .occlude()
                    .on_mouse_down_out(move |_, _, cx| close(cx))
                    .child(menu),
            )
        });

        let focus = state.read(cx).focus.clone();
        let pressed = state.clone();
        div()
            .size_full()
            .track_focus(&focus)
            .on_key_down(move |event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    close(cx);
                }
            })
            .child(
                div()
                    .id(ElementId::from(id.clone()))
                    .debug_selector(|| id.into())
                    .size_full()
                    .cursor_pointer()
                    // Runs before the menu notices that the button went down outside of it.
                    .capture_any_mouse_down(move |_, _, cx| {
                        pressed.update(cx, |state, _| state.is_closing = state.open.is_some());
                    })
                    .on_click(move |event: &ClickEvent, window, cx| {
                        state.update(cx, |state, cx| {
                            if !std::mem::take(&mut state.is_closing) {
                                state.open = Some(event.position());
                                // For the Escape key.
                                state.focus.focus(window, cx);
                                cx.notify();
                            }
                        });
                    })
                    .child(content),
            )
            .children(menu)
    }
}

/// Offers the styles of a class, with the name of the one that is selected, in one line.
pub fn style_choice(
    class: ChartClass,
    selected: ChartStyle,
    cx: &App,
    choose: impl Fn(ChartStyle, &mut App) + 'static,
) -> Div {
    let (name, tiles) = style_parts(class, selected, cx, choose);
    div()
        .flex()
        .items_center()
        .justify_between()
        .child(name)
        .child(tiles)
}

/// The name of the selected style, and a tile for each.
fn style_parts(
    class: ChartClass,
    selected: ChartStyle,
    cx: &App,
    choose: impl Fn(ChartStyle, &mut App) + 'static,
) -> (Div, Div) {
    let scheme = Theme::of(cx);
    let selected = class.resolve(selected);
    let choose = Rc::new(choose);
    let tiles = class.styles().iter().map(|&style| {
        let choose = choose.clone();
        let (background, color) = if style == selected {
            (scheme.primary, scheme.on_primary)
        } else {
            (scheme.surface_container_highest, scheme.on_surface_variant)
        };
        div()
            .id(style.label())
            .debug_selector(|| format!("style-{}", style.label()))
            .size(px(34.))
            .rounded(corner::S)
            .bg(background)
            .cursor_pointer()
            .hover(|tile| tile.opacity(0.8))
            .flex()
            .items_center()
            .justify_center()
            .child(Icon::new(style.icon()).size(px(20.)).color(color))
            .tooltip(Tooltip::text(style.label()))
            .on_click(move |_, _, cx| choose(style, cx))
    });
    let name = div()
        .flex()
        .gap_1()
        .type_style(type_scale::BODY_MEDIUM)
        .child(div().text_color(scheme.on_surface_variant).child("Style:"))
        .child(
            div()
                .type_emphasized(type_scale::BODY_MEDIUM)
                .child(selected.label()),
        );
    (name, div().flex().gap_1().children(tiles))
}

fn row(index: usize, choice: Choice, close: impl Fn(&mut App) + 'static) -> impl IntoElement {
    let Choice {
        label,
        color,
        selected,
        on_click,
        is_toggle,
    } = choice;
    let selector = format!("choice-{label}");
    let item = MenuItem::new(("choice", index), label)
        .selected(selected)
        .on_click(move |_, _, cx| {
            if !is_toggle {
                close(cx);
            }
            on_click(cx);
        });
    let item = match color {
        Some(color) => item.leading(div().flex_none().size_2().rounded_full().bg(color)),
        None => item,
    };
    let item = if is_toggle {
        // Only shows the state: a click on it is one on the line.
        item.trailing(Checkbox::new(("checkbox", index), selected))
    } else {
        item
    };
    div()
        .when(index > 0, |row| row.pt(GAP))
        .child(div().debug_selector(|| selector).child(item))
}
