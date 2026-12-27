use gpui::{
    Context, Entity, IntoElement, Pixels, Render, SharedString, Subscription, Window, div,
    prelude::*, px,
};
use monitor_design::{
    Button, Emblem, Modal, ShapeName, TextField, TextFieldEvent, Theme, TypeScaleExt, font_family,
    presence, type_scale,
};

use crate::config::{AppConfig, RemoteServer};

/// Dialog for changing the name of a remote server. Its address stays the same.
#[derive(Default)]
pub struct RenameServerDialog {
    open: bool,
    /// Kept while the dialog leaves.
    renaming: Option<Renaming>,
}

struct Renaming {
    server_id: String,
    address: SharedString,
    /// A new one each time: a field selects its text only if it was drawn without focus before.
    field: Entity<TextField>,
    _field_events: Subscription,
}

impl RenameServerDialog {
    const WIDTH: Pixels = px(400.);

    pub fn show(&mut self, server_id: String, window: &mut Window, cx: &mut Context<Self>) {
        let servers = &cx.global::<AppConfig>().servers;
        let Some(RemoteServer { name, address, .. }) = servers.find_remote(&server_id).cloned()
        else {
            return;
        };
        let address = SharedString::from(address);
        let field = cx.new(|cx| {
            let mut field = TextField::new(cx)
                .compact()
                .icon("pen")
                // What it is called without a name of its own.
                .placeholder(address.clone())
                .select_all_on_focus(true);
            field.set_text(name, cx);
            field.focus(window, cx);
            field
        });
        let events = cx.subscribe(&field, |this, _, event: &TextFieldEvent, cx| match event {
            TextFieldEvent::Changed(_) => {}
            TextFieldEvent::Submitted(_) => this.submit(cx),
            TextFieldEvent::Cancelled => this.close(cx),
        });
        self.open = true;
        self.renaming = Some(Renaming {
            server_id,
            address,
            field,
            _field_events: events,
        });
        cx.notify();
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        self.open = false;
        cx.notify();
    }

    fn submit(&mut self, cx: &mut Context<Self>) {
        // It can still be clicked while it leaves.
        if let Some(renaming) = self.renaming.as_ref().filter(|_| self.open) {
            let name = renaming.field.read(cx).text().clone();
            let id = renaming.server_id.clone();
            AppConfig::update(cx, |app| app.servers.rename(&id, &name));
            self.close(cx);
        }
    }
}

impl Render for RenameServerDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let presence = presence("rename-server-presence", self.open, window, cx);
        let this = cx.weak_entity();
        let subdued = Theme::of(cx).on_surface_variant;
        div()
            .absolute()
            .inset_0()
            .when(presence.is_none(), |layer| layer.invisible())
            .font_family(font_family())
            .children(
                presence
                    .zip(self.renaming.as_ref())
                    .map(|(presence, renaming)| {
                        let (dismiss, cancel, rename) = (this.clone(), this.clone(), this);
                        Modal::new("rename-server-dialog", "Rename server", move |_, cx| {
                            let _ = dismiss.update(cx, |this, cx| this.close(cx));
                        })
                        .width(Self::WIDTH)
                        .presence(presence)
                        .emblem(Emblem::new(
                            "rename-server-emblem",
                            "pen",
                            ShapeName::Cookie6,
                        ))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_2()
                                .child(renaming.field.clone())
                                .child(
                                    div()
                                        .type_style(type_scale::BODY_SMALL)
                                        .text_color(subdued)
                                        .child(format!(
                                            "Leave it empty to show {}.",
                                            renaming.address
                                        )),
                                ),
                        )
                        .action(Button::new("cancel-rename", "Cancel").text().on_click(
                            move |_, _, cx| {
                                let _ = cancel.update(cx, |this, cx| this.close(cx));
                            },
                        ))
                        .action(
                            div().debug_selector(|| "confirm-rename".into()).child(
                                Button::new("confirm-rename", "Rename").filled().on_click(
                                    move |_, _, cx| {
                                        let _ = rename.update(cx, |this, cx| this.submit(cx));
                                    },
                                ),
                            ),
                        )
                    }),
            )
    }
}
