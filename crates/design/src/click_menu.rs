use std::rc::Rc;

use gpui::{
    Anchor, AnyElement, App, ClickEvent, ElementId, FocusHandle, Hsla, IntoElement, KeyDownEvent,
    Pixels, Point, RenderOnce, SharedString, Window, div, prelude::*, px,
};
use gpui_m3::{Checkbox, Menu, MenuItem, context_menu};

/// Keeps the backgrounds of selected lines apart.
const GAP: Pixels = px(4.);

type Handler = Rc<dyn Fn(&mut App)>;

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
        }
    }
}

impl RenderOnce for ClickMenu {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self {
            id,
            content,
            choices,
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
            let menu = Menu::new("menu").width(240.).origin(Anchor::TopLeft);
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
