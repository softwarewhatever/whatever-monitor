use gpui::{
    Anchor, Context, FocusHandle, IntoElement, Pixels, Point, Render, SharedString, Window, div,
    prelude::*,
};
use monitor_design::{Menu, MenuItem, context_menu, font_family};

use crate::{
    config::AppConfig,
    layout::{Layout, Page},
};

/// The menu on a page's button in the navigation rail, to split the window and undo it.
pub struct PageMenu {
    /// The page it is for, and where it was opened.
    open: Option<(Page, Point<Pixels>)>,
    focus: FocusHandle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Action {
    /// Shows `page` next to `neighbor`, which is already shown.
    Split {
        neighbor: Page,
        page: Page,
    },
    ShowAlone(Page),
    Close(Page),
}

impl Action {
    fn available(page: Page, layout: &Layout) -> Vec<Self> {
        if !layout.shows(page) {
            let beside = |neighbor| Self::Split { neighbor, page };
            layout.pages().map(beside).collect()
        } else if layout.is_split() {
            vec![Self::ShowAlone(page), Self::Close(page)]
        } else {
            let others = Page::ALL.into_iter().filter(|other| *other != page);
            let beside = |other| Self::Split {
                neighbor: page,
                page: other,
            };
            others.map(beside).collect()
        }
    }

    /// As it reads in the menu of `page`.
    fn label(self, page: Page) -> SharedString {
        match self {
            Self::Split {
                neighbor,
                page: opened,
            } => {
                let other = if opened == page { neighbor } else { opened };
                format!("Split view with {}", other.label()).into()
            }
            Self::ShowAlone(_) => "Show alone".into(),
            Self::Close(page) => format!("Close {}", page.label()).into(),
        }
    }

    fn icon(self) -> &'static str {
        match self {
            Self::Split { .. } => "panel-right",
            Self::ShowAlone(_) => "maximize",
            Self::Close(_) => "x",
        }
    }

    fn apply(self, layout: &mut Layout) {
        match self {
            Self::Split { neighbor, page } => layout.show_beside(neighbor, page),
            Self::ShowAlone(page) => layout.show_alone(page),
            Self::Close(page) => layout.close(page),
        }
    }
}

impl PageMenu {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            open: None,
            focus: cx.focus_handle(),
        }
    }

    pub fn show(
        &mut self,
        page: Page,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open = Some((page, position));
        // For the Escape key.
        self.focus.focus(window, cx);
        cx.notify();
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        self.open = None;
        cx.notify();
    }
}

impl Render for PageMenu {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let menu = self.open.map(|(page, position)| {
            let actions = Action::available(page, &cx.global::<AppConfig>().layout);
            let menu = Menu::new(("page-menu", page as usize)).origin(Anchor::TopLeft);
            let menu = actions
                .into_iter()
                .enumerate()
                .fold(menu, |menu, (index, action)| {
                    let label = action.label(page);
                    let selector = format!("menu-{label}");
                    menu.item(
                        div().debug_selector(|| selector).child(
                            MenuItem::new(("action", index), label)
                                .icon(action.icon())
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.close(cx);
                                    AppConfig::update(cx, |app| action.apply(&mut app.layout));
                                })),
                        ),
                    )
                });
            context_menu(
                position,
                div()
                    .occlude()
                    .on_mouse_down_out(cx.listener(|this, _, _, cx| this.close(cx)))
                    .child(menu),
            )
        });
        div()
            .absolute()
            .inset_0()
            // Lets clicks through while there is no menu.
            .when(menu.is_none(), |layer| layer.invisible())
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    this.close(cx);
                }
            }))
            .font_family(font_family())
            .children(menu)
    }
}

#[cfg(test)]
mod tests {
    use super::{Page::*, *};

    #[test]
    fn offers_what_makes_sense_for_the_layout() {
        let labels = |page, layout: &Layout| -> Vec<String> {
            let actions = Action::available(page, layout);
            let label = |action: Action| action.label(page).to_string();
            actions.into_iter().map(label).collect()
        };
        let mut layout = Layout::default();
        assert_eq!(labels(Memory, &layout), ["Split view with CPU"]);
        assert_eq!(
            labels(Cpu, &layout),
            [
                "Split view with System",
                "Split view with Expressiveness",
                "Split view with Memory",
                "Split view with GPU",
                "Split view with Disks",
                "Split view with Network",
                "Split view with Apps",
                "Split view with Processes",
                "Split view with Docker",
                "Split view with Failures",
            ]
        );
        layout.show_beside(Cpu, Memory);
        assert_eq!(labels(Memory, &layout), ["Show alone", "Close Memory"]);
        assert_eq!(
            labels(Processes, &layout),
            ["Split view with CPU", "Split view with Memory"]
        );
    }
}
