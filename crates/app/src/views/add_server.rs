use gpui::{
    Context, Entity, FocusHandle, IntoElement, KeyDownEvent, Pixels, Render, SharedString,
    Subscription, Window, div, prelude::*, px,
};
use monitor_design::{
    Button, Emblem, Modal, ShapeName, Switch, TextField, TextFieldEvent, Theme, TypeScaleExt,
    font_family, presence, type_scale,
};

use crate::config::AppConfig;

/// Dialog for adding a remote SSH server ("user@host").
pub struct AddServerDialog {
    open: bool,
    focus: FocusHandle,
    name_field: Entity<TextField>,
    address_field: Entity<TextField>,
    name: SharedString,
    address: SharedString,
    error: Option<&'static str>,
    _subscriptions: [Subscription; 2],
}

impl AddServerDialog {
    const WIDTH: Pixels = px(440.);

    pub fn new(cx: &mut Context<Self>) -> Self {
        let name_field = cx.new(|cx| {
            TextField::new(cx)
                .compact()
                .icon("monitor")
                .placeholder("My VPS (optional)")
        });
        let address_field = cx.new(|cx| {
            TextField::new(cx)
                .compact()
                .icon("terminal")
                .placeholder("user@host")
        });
        let name_sub =
            cx.subscribe(
                &name_field,
                |this, field, event: &TextFieldEvent, cx| match event {
                    TextFieldEvent::Changed(text) => {
                        this.name = text.clone();
                        cx.notify();
                    }
                    TextFieldEvent::Submitted(_) => this.submit(cx),
                    TextFieldEvent::Cancelled => {
                        field.update(cx, |field, cx| field.set_text("", cx));
                    }
                },
            );
        let addr_sub =
            cx.subscribe(
                &address_field,
                |this, field, event: &TextFieldEvent, cx| match event {
                    TextFieldEvent::Changed(text) => {
                        this.address = text.clone();
                        this.error = None;
                        cx.notify();
                    }
                    TextFieldEvent::Submitted(_) => this.submit(cx),
                    TextFieldEvent::Cancelled => {
                        field.update(cx, |field, cx| field.set_text("", cx));
                    }
                },
            );
        Self {
            open: false,
            focus: cx.focus_handle(),
            name_field,
            address_field,
            name: SharedString::default(),
            address: SharedString::default(),
            error: None,
            _subscriptions: [name_sub, addr_sub],
        }
    }

    pub fn show(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open = true;
        self.name = SharedString::default();
        self.address = SharedString::default();
        self.error = None;
        self.name_field
            .update(cx, |field, cx| field.set_text("", cx));
        self.address_field
            .update(cx, |field, cx| field.set_text("", cx));
        self.focus.focus(window, cx);
        cx.notify();
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        self.open = false;
        self.error = None;
        cx.notify();
    }

    fn submit(&mut self, cx: &mut Context<Self>) {
        let address = self.address.trim().to_owned();
        if address.is_empty() {
            self.error = Some("Enter an SSH destination such as user@host");
            cx.notify();
            return;
        }
        let name = self.name.trim().to_owned();
        AppConfig::update(cx, |app| {
            app.servers.add(name, address);
        });
        self.close(cx);
    }
}

impl Render for AddServerDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let presence = presence("add-server-presence", self.open, window, cx);
        let this = cx.weak_entity();
        let scheme = Theme::of(cx);
        let keep_connected = cx.global::<AppConfig>().servers.keep_connected;

        div()
            .absolute()
            .inset_0()
            .when(presence.is_none(), |layer| layer.invisible())
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    this.close(cx);
                }
            }))
            .font_family(font_family())
            .children(presence.map(|presence| {
                let dismiss = this.clone();
                let cancel = this.clone();
                let add = this.clone();
                Modal::new("add-server-dialog", "Add server", move |_, cx| {
                    let _ = dismiss.update(cx, |this, cx| this.close(cx));
                })
                .width(Self::WIDTH)
                .presence(presence)
                .emblem(Emblem::new(
                    "add-server-emblem",
                    "terminal",
                    ShapeName::Cookie6,
                ))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_3()
                        .child(
                            div()
                                .type_style(type_scale::BODY_SMALL)
                                .text_color(scheme.on_surface_variant)
                                .child("Connects over SSH (read-only) using your system ssh config and keys."),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .child(
                                    div()
                                        .type_style(type_scale::LABEL_MEDIUM)
                                        .text_color(scheme.on_surface)
                                        .child("SSH address"),
                                )
                                .child(self.address_field.clone()),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .child(
                                    div()
                                        .type_style(type_scale::LABEL_MEDIUM)
                                        .text_color(scheme.on_surface)
                                        .child("Name"),
                                )
                                .child(self.name_field.clone()),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_3()
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .child(
                                            div()
                                                .type_style(type_scale::LABEL_MEDIUM)
                                                .text_color(scheme.on_surface)
                                                .child("Keep every machine running"),
                                        )
                                        .child(
                                            div()
                                                .type_style(type_scale::BODY_SMALL)
                                                .text_color(scheme.on_surface_variant)
                                                .child("Otherwise only the one you are looking at."),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex_none()
                                        .debug_selector(|| "keep-connected".into())
                                        .child(
                                            Switch::new("keep-connected", keep_connected)
                                                .on_toggle(|on, _, cx| {
                                                    AppConfig::update(cx, |app| {
                                                        app.servers.keep_connected = on;
                                                    });
                                                }),
                                        ),
                                ),
                        )
                        .children(self.error.map(|error| {
                            div()
                                .type_style(type_scale::BODY_SMALL)
                                .text_color(scheme.error)
                                .child(error)
                        })),
                )
                .action(Button::new("cancel-server", "Cancel").text().on_click(
                    move |_, _, cx| {
                        let _ = cancel.update(cx, |this, cx| this.close(cx));
                    },
                ))
                .action(
                    div().debug_selector(|| "confirm-add-server".into()).child(
                        Button::new("confirm-add-server", "Add")
                            .filled()
                            .on_click(move |_, _, cx| {
                                let _ = add.update(cx, |this, cx| this.submit(cx));
                            }),
                    ),
                )
            }))
    }
}
