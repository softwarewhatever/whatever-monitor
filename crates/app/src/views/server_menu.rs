use gpui::{
    Anchor, Context, Entity, FocusHandle, IntoElement, Pixels, Point, Render, SharedString, Window,
    div, prelude::*,
};
use monitor_design::{Menu, MenuItem, context_menu, font_family};

use super::rename_server::RenameServerDialog;
use crate::{
    config::{AppConfig, LOCAL_SERVER_ID},
    servers::ServerManager,
    time_machine::TimeMachine,
};

/// The menu of a remote server in the navigation rail.
pub struct ServerMenu {
    /// The server it is for, and where it was opened.
    open: Option<(SharedString, Point<Pixels>)>,
    rename: Entity<RenameServerDialog>,
    focus: FocusHandle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Action {
    Rename,
    UpdateAgent,
    UninstallAgent,
    Remove,
}

impl Action {
    /// In the past, nothing can be done to the server itself.
    fn available(in_past: bool) -> &'static [Self] {
        if in_past {
            &[Self::Rename, Self::Remove]
        } else {
            &[
                Self::Rename,
                Self::UpdateAgent,
                Self::UninstallAgent,
                Self::Remove,
            ]
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Rename => "Rename",
            Self::UpdateAgent => "Update or reinstall agent",
            Self::UninstallAgent => "Uninstall agent",
            Self::Remove => "Remove from list",
        }
    }

    fn icon(self) -> &'static str {
        match self {
            Self::Rename => "pen",
            Self::UpdateAgent => "refresh",
            Self::UninstallAgent => "trash",
            Self::Remove => "x",
        }
    }
}

impl ServerMenu {
    pub fn new(rename: Entity<RenameServerDialog>, cx: &mut Context<Self>) -> Self {
        Self {
            open: None,
            rename,
            focus: cx.focus_handle(),
        }
    }

    pub fn show(
        &mut self,
        server_id: SharedString,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if server_id == LOCAL_SERVER_ID {
            return;
        }
        self.open = Some((server_id, position));
        // For the Escape key.
        self.focus.focus(window, cx);
        cx.notify();
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        self.open = None;
        cx.notify();
    }

    fn run(
        &mut self,
        action: Action,
        server_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close(cx);
        let id = server_id.to_owned();
        match action {
            Action::Rename => self
                .rename
                .update(cx, |dialog, cx| dialog.show(id, window, cx)),
            Action::UpdateAgent => ServerManager::install_agent_for(id, None, true, cx),
            Action::UninstallAgent => ServerManager::uninstall_agent_for(id, true, cx),
            Action::Remove => AppConfig::update(cx, |app| app.remove_server(&id)),
        }
    }
}

impl Render for ServerMenu {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let in_past = TimeMachine::global(cx).read(cx).moment().is_some();
        let menu = self.open.clone().map(|(server_id, position)| {
            let menu = Menu::new(SharedString::from(format!("server-menu-{server_id}")))
                .origin(Anchor::TopLeft);
            let menu = Action::available(in_past)
                .iter()
                .fold(menu, |menu, &action| {
                    let server_id = server_id.clone();
                    let label = action.label();
                    menu.item(
                        div().debug_selector(|| format!("menu-{label}")).child(
                            MenuItem::new(label, label)
                                .icon(action.icon())
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.run(action, &server_id, window, cx);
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
