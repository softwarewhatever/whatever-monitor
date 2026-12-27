//! Modal dialog for adding or editing a declarative dashboard widget inside `sources.d/<id>.toml`.

use gpui::{
    Context, Entity, FocusHandle, IntoElement, KeyDownEvent, Pixels, Render, SharedString,
    Subscription, Window, div, prelude::*, px,
};
use monitor_core::{
    SourceWidget, StoredSource, WidgetKind, WidgetWidth, humanize_metric_name, is_status_metric,
};
use monitor_design::{
    Button, Chip, Emblem, Modal, ShapeName, TextField, TextFieldEvent, Theme, TypeScaleExt,
    font_family, presence, type_scale,
};

use crate::hub::Hub;

const KIND_OPTIONS: &[(WidgetKind, &str)] = &[
    (WidgetKind::Status, "Status"),
    (WidgetKind::Stat, "Stat"),
    (WidgetKind::Breakdown, "Breakdown"),
    (WidgetKind::Chart, "Chart"),
];

const WIDTH_OPTIONS: &[(WidgetWidth, &str)] = &[
    (WidgetWidth::Half, "Half width"),
    (WidgetWidth::Full, "Full width"),
];

type OnSaved = Box<dyn Fn(&mut Context<WidgetEditorModal>)>;

/// Visual editor for a single `[[widgets]]` card pushed atomically to `sources.d/<id>.toml`.
pub struct WidgetEditorModal {
    open: bool,
    stored: Option<StoredSource>,
    seed_widgets: Vec<SourceWidget>,
    edit_index: Option<usize>,
    available_metrics: Vec<String>,
    kind: WidgetKind,
    width: WidgetWidth,
    selected_metrics: Vec<String>,
    title_field: Entity<TextField>,
    unit_field: Entity<TextField>,
    extra_metrics_field: Entity<TextField>,
    title: SharedString,
    unit: SharedString,
    extra_metrics: SharedString,
    saving: bool,
    error: Option<String>,
    focus: FocusHandle,
    on_saved: OnSaved,
    _subscriptions: [Subscription; 3],
}

impl WidgetEditorModal {
    const WIDTH: Pixels = px(500.);

    pub fn new(on_saved: impl Fn(&mut Context<Self>) + 'static, cx: &mut Context<Self>) -> Self {
        let title_field = cx.new(|cx| {
            TextField::new(cx)
                .compact()
                .placeholder("DB Pool Connections")
        });
        let unit_field = cx.new(|cx| {
            TextField::new(cx)
                .compact()
                .placeholder("conns, ms, req/s (optional)")
        });
        let extra_metrics_field = cx.new(|cx| {
            TextField::new(cx)
                .compact()
                .placeholder("Additional metric names (comma-separated)")
        });

        let title_sub = cx.subscribe(&title_field, |this, _, event: &TextFieldEvent, cx| {
            if let TextFieldEvent::Changed(text) = event {
                this.title = text.clone();
                this.error = None;
                cx.notify();
            }
        });
        let unit_sub = cx.subscribe(&unit_field, |this, _, event: &TextFieldEvent, cx| {
            if let TextFieldEvent::Changed(text) = event {
                this.unit = text.clone();
                this.error = None;
                cx.notify();
            }
        });
        let extra_sub = cx.subscribe(
            &extra_metrics_field,
            |this, _, event: &TextFieldEvent, cx| {
                if let TextFieldEvent::Changed(text) = event {
                    this.extra_metrics = text.clone();
                    this.error = None;
                    cx.notify();
                }
            },
        );

        Self {
            open: false,
            stored: None,
            seed_widgets: Vec::new(),
            edit_index: None,
            available_metrics: Vec::new(),
            kind: WidgetKind::Chart,
            width: WidgetWidth::Half,
            selected_metrics: Vec::new(),
            title_field,
            unit_field,
            extra_metrics_field,
            title: SharedString::default(),
            unit: SharedString::default(),
            extra_metrics: SharedString::default(),
            saving: false,
            error: None,
            focus: cx.focus_handle(),
            on_saved: Box::new(on_saved),
            _subscriptions: [title_sub, unit_sub, extra_sub],
        }
    }

    pub fn show_new(
        &mut self,
        stored: StoredSource,
        seed_widgets: Vec<SourceWidget>,
        available_metrics: Vec<String>,
        preselect_metric: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open = true;
        self.stored = Some(stored);
        self.seed_widgets = seed_widgets;
        self.edit_index = None;
        self.available_metrics = available_metrics;
        self.saving = false;
        self.error = None;

        if let Some(metric) = preselect_metric {
            let title = humanize_metric_name(&metric);
            self.kind = if is_status_metric(&metric) {
                WidgetKind::Status
            } else {
                WidgetKind::Chart
            };
            self.width = if self.kind == WidgetKind::Status {
                WidgetWidth::Full
            } else {
                WidgetWidth::Half
            };
            self.selected_metrics = vec![metric];
            self.title = title.clone().into();
            self.title_field.update(cx, |f, cx| f.set_text(title, cx));
        } else {
            self.kind = WidgetKind::Chart;
            self.width = WidgetWidth::Half;
            self.selected_metrics.clear();
            self.title = SharedString::default();
            self.title_field.update(cx, |f, cx| f.set_text("", cx));
        }

        self.unit = SharedString::default();
        self.extra_metrics = SharedString::default();
        self.unit_field.update(cx, |f, cx| f.set_text("", cx));
        self.extra_metrics_field
            .update(cx, |f, cx| f.set_text("", cx));
        self.focus.focus(window, cx);
        cx.notify();
    }

    pub fn show_edit(
        &mut self,
        stored: StoredSource,
        seed_widgets: Vec<SourceWidget>,
        available_metrics: Vec<String>,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(widget) = seed_widgets.get(index).cloned() else {
            return;
        };
        self.open = true;
        self.stored = Some(stored);
        self.seed_widgets = seed_widgets;
        self.edit_index = Some(index);
        self.available_metrics = available_metrics;
        self.kind = widget.kind;
        self.width = widget.width;
        self.selected_metrics = widget.metrics;
        self.title = widget.title.clone().into();
        let unit = widget.unit.unwrap_or_default();
        self.unit = unit.clone().into();
        self.extra_metrics = SharedString::default();
        self.saving = false;
        self.error = None;

        self.title_field
            .update(cx, |f, cx| f.set_text(widget.title, cx));
        self.unit_field.update(cx, |f, cx| f.set_text(unit, cx));
        self.extra_metrics_field
            .update(cx, |f, cx| f.set_text("", cx));
        self.focus.focus(window, cx);
        cx.notify();
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        self.open = false;
        self.saving = false;
        self.error = None;
        cx.notify();
    }

    fn choose_kind(&mut self, kind: WidgetKind) {
        if kind == WidgetKind::Status {
            self.width = WidgetWidth::Full;
        } else {
            self.selected_metrics
                .retain(|metric| !is_status_metric(metric));
        }
        self.kind = kind;
    }

    /// Leaves only metrics that say what is up or down, or only others: 0 is bad for the first, and an
    /// amount for the others, so they make no sense in one card. Those of the first have their own
    /// kind of card.
    fn separate(&mut self, is_status: bool) {
        let was_status = self.selected_metrics.iter().any(|it| is_status_metric(it));
        self.selected_metrics
            .retain(|metric| is_status_metric(metric) == is_status);
        if is_status {
            self.kind = WidgetKind::Status;
            self.width = WidgetWidth::Full;
        } else if was_status {
            self.kind = WidgetKind::Chart;
        }
    }

    fn toggle_metric(&mut self, metric: &str, cx: &mut Context<Self>) {
        if let Some(pos) = self.selected_metrics.iter().position(|m| m == metric) {
            self.selected_metrics.remove(pos);
        } else {
            self.selected_metrics.push(metric.to_owned());
            self.separate(is_status_metric(metric));
            if self.title.trim().is_empty() {
                let title = humanize_metric_name(metric);
                self.title = title.clone().into();
                self.title_field.update(cx, |f, cx| f.set_text(title, cx));
            }
        }
        self.error = None;
        cx.notify();
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        if self.saving {
            return;
        }
        let Some(stored) = self.stored.clone() else {
            return;
        };
        let mut metrics = self.selected_metrics.clone();
        for extra in self.extra_metrics.split(',') {
            let trimmed = extra.trim();
            if !trimmed.is_empty() && !metrics.iter().any(|m| m == trimmed) {
                metrics.push(trimmed.to_owned());
            }
        }
        if metrics.is_empty() {
            self.error = Some("Select at least one metric for this widget".into());
            cx.notify();
            return;
        }
        let statuses = metrics.iter().filter(|it| is_status_metric(it)).count();
        if statuses > 0 && (statuses < metrics.len() || self.kind != WidgetKind::Status) {
            self.error =
                Some("What is up or down needs a Status card without other metrics".into());
            cx.notify();
            return;
        }
        let title = self.title.trim().to_owned();
        if title.is_empty() {
            self.error = Some("Enter a title for this widget".into());
            cx.notify();
            return;
        }
        let unit = {
            let trimmed = self.unit.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_owned())
        };
        let widget = SourceWidget {
            title,
            kind: self.kind,
            metrics,
            unit,
            width: self.width,
        };

        let mut spec = stored.spec;
        if spec.widgets.is_empty() {
            spec.widgets = self.seed_widgets.clone();
        }
        match self.edit_index {
            Some(index) if index < spec.widgets.len() => spec.widgets[index] = widget,
            _ => spec.widgets.push(widget),
        }

        let backend = cx.global::<Hub>().backend();
        let expected_hash = Some(stored.content_hash);
        self.saving = true;
        self.error = None;
        cx.notify();

        let task = cx
            .background_executor()
            .spawn(async move { backend.upsert_source(expected_hash, spec) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.saving = false;
                match result {
                    Ok(_) => {
                        this.close(cx);
                        let cb = std::mem::replace(&mut this.on_saved, Box::new(|_| {}));
                        cb(cx);
                        this.on_saved = cb;
                    }
                    Err(err) => {
                        this.error = Some(err.to_string());
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }
}

impl Render for WidgetEditorModal {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let presence = presence("widget-editor-presence", self.open, window, cx);
        let this = cx.weak_entity();
        let scheme = Theme::of(cx);
        let modal_title = if self.edit_index.is_some() {
            "Edit chart"
        } else {
            "Add chart"
        };
        let save_label = if self.saving { "Saving…" } else { "Save" };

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
                let save_ref = this.clone();

                let kind_chips = KIND_OPTIONS.iter().map(|&(kind, label_text)| {
                    let selected = self.kind == kind;
                    let modal = this.clone();
                    div()
                        .debug_selector(move || format!("widget-kind-{label_text}"))
                        .child(
                            Chip::new(
                                SharedString::from(format!("wkind-{label_text}")),
                                label_text,
                            )
                            .filter(selected)
                            .on_click(move |_, _, cx| {
                                let _ = modal.update(cx, |this, cx| {
                                    this.choose_kind(kind);
                                    cx.notify();
                                });
                            }),
                        )
                });

                let width_chips = WIDTH_OPTIONS.iter().map(|&(width, label_text)| {
                    let selected = self.width == width;
                    let modal = this.clone();
                    Chip::new(
                        SharedString::from(format!("wwidth-{label_text}")),
                        label_text,
                    )
                    .filter(selected)
                    .on_click(move |_, _, cx| {
                        let _ = modal.update(cx, |this, cx| {
                            this.width = width;
                            cx.notify();
                        });
                    })
                });

                let metric_chips = self.available_metrics.iter().map(|metric| {
                    let selected = self.selected_metrics.iter().any(|m| m == metric);
                    let name = metric.clone();
                    let toggle_name = metric.clone();
                    let modal = this.clone();
                    div()
                        .debug_selector(move || format!("widget-metric-{name}"))
                        .child(
                            Chip::new(
                                SharedString::from(format!("wmetric-{toggle_name}")),
                                toggle_name.clone(),
                            )
                            .filter(selected)
                            .on_click(move |_, _, cx| {
                                let _ = modal.update(cx, |this, cx| {
                                    this.toggle_metric(&toggle_name, cx);
                                });
                            }),
                        )
                });

                let body = div()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(field_label("Card type", scheme.on_surface))
                            .child(div().flex().flex_wrap().gap_1p5().children(kind_chips)),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(
                                div()
                                    .flex_1()
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .child(field_label("Title", scheme.on_surface))
                                    .child(self.title_field.clone()),
                            )
                            .child(
                                div()
                                    .w(px(140.))
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .child(field_label("Unit", scheme.on_surface))
                                    .child(self.unit_field.clone()),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(field_label("Layout width", scheme.on_surface))
                            .child(div().flex().gap_1p5().children(width_chips)),
                    )
                    .when(!self.available_metrics.is_empty(), |col| {
                        col.child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .child(field_label("Metrics", scheme.on_surface))
                                .child(div().flex().flex_wrap().gap_1p5().children(metric_chips)),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(field_label("Extra metric names", scheme.on_surface))
                            .child(self.extra_metrics_field.clone()),
                    )
                    .children(self.error.clone().map(|error| {
                        div()
                            .type_style(type_scale::BODY_SMALL)
                            .text_color(scheme.error)
                            .child(error)
                    }));

                Modal::new("widget-editor-dialog", modal_title, move |_, cx| {
                    let _ = dismiss.update(cx, |this, cx| this.close(cx));
                })
                .width(Self::WIDTH)
                .presence(presence)
                .emblem(Emblem::new(
                    "widget-editor-emblem",
                    "blocks",
                    ShapeName::Cookie7,
                ))
                .child(body)
                .action(
                    Button::new("cancel-widget", "Cancel")
                        .text()
                        .on_click(move |_, _, cx| {
                            let _ = cancel.update(cx, |this, cx| this.close(cx));
                        }),
                )
                .action(
                    div().debug_selector(|| "save-widget".into()).child(
                        Button::new("save-widget", save_label)
                            .filled()
                            .disabled(self.saving)
                            .on_click(move |_, _, cx| {
                                let _ = save_ref.update(cx, |this, cx| this.save(cx));
                            }),
                    ),
                )
            }))
    }
}

fn field_label(text: &'static str, color: gpui::Hsla) -> impl IntoElement {
    div()
        .type_style(type_scale::LABEL_MEDIUM)
        .text_color(color)
        .child(text)
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;

    use super::*;
    use crate::views::testing::fake_app;

    #[gpui::test]
    fn what_is_up_or_down_gets_a_card_without_other_metrics(cx: &mut TestAppContext) {
        let _app = cx.update(fake_app);
        let editor = cx.update(|cx| cx.new(|cx| WidgetEditorModal::new(|_| {}, cx)));
        editor.update(cx, |editor, cx| {
            let mut toggled = |metric: &str| {
                editor.toggle_metric(metric, cx);
                (editor.kind, editor.selected_metrics.clone())
            };
            assert_eq!(toggled("jobs"), (WidgetKind::Chart, vec!["jobs".into()]));
            let (kind, metrics) = toggled("dependency_up");
            assert_eq!(kind, WidgetKind::Status);
            assert_eq!(metrics, ["dependency_up"]);
            assert_eq!(toggled("up").1, ["dependency_up", "up"]);
            assert_eq!(toggled("jobs"), (WidgetKind::Chart, vec!["jobs".into()]));

            // Others may say it too, if the user knows that they do.
            editor.choose_kind(WidgetKind::Status);
            editor.toggle_metric("workers_ready", cx);
            assert_eq!(editor.kind, WidgetKind::Status);
            assert_eq!(editor.selected_metrics, ["jobs", "workers_ready"]);
            editor.toggle_metric("up", cx);
            editor.choose_kind(WidgetKind::Chart);
            assert!(editor.selected_metrics.is_empty());
        });
    }
}
