//! Modal dialog for adding or editing a single external Prometheus source (`sources.d/<id>.toml`),
//! with preset chips, live in-host test-scraping, and atomic push over the active `Backend`.

use gpui::{
    Context, Entity, FocusHandle, IntoElement, KeyDownEvent, Pixels, Render, SharedString,
    Subscription, Window, div, prelude::*, px,
};
use monitor_core::{
    DEFAULT_INTERVAL_SECS, DEFAULT_MAX_SERIES, SOURCE_PRESETS, SourcePreset, SourceProbeResult,
    SourceSpec, find_preset, slugify_source_id,
};
use monitor_design::{
    Button, Chip, Emblem, Modal, ShapeName, Switch, TextField, TextFieldEvent, Theme, TypeScaleExt,
    corner, font_family, presence, type_scale,
};

use crate::{config::AppConfig, hub::Hub, servers};

const INTERVAL_CHOICES: &[u32] = &[5, 10, 30, 60];

enum ProbeState {
    Idle,
    Running,
    Done(SourceProbeResult),
    Failed(String),
}

type OnSaved = Box<dyn Fn(&mut Context<SourceEditorModal>)>;

/// Dialog for creating or editing a single `sources.d/<id>.toml` file on the active machine.
pub struct SourceEditorModal {
    open: bool,
    editing: bool,
    expected_hash: Option<String>,
    existing_widgets: Vec<monitor_core::SourceWidget>,
    id_touched: bool,
    focus: FocusHandle,
    preset: Option<String>,
    interval_secs: u32,
    enabled: bool,
    name_field: Entity<TextField>,
    id_field: Entity<TextField>,
    url_field: Entity<TextField>,
    include_field: Entity<TextField>,
    max_series_field: Entity<TextField>,
    name: SharedString,
    id: SharedString,
    url: SharedString,
    include: SharedString,
    max_series: SharedString,
    probe: ProbeState,
    saving: bool,
    error: Option<String>,
    on_saved: OnSaved,
    _subscriptions: [Subscription; 5],
}

impl SourceEditorModal {
    const WIDTH: Pixels = px(520.);

    pub fn new(on_saved: impl Fn(&mut Context<Self>) + 'static, cx: &mut Context<Self>) -> Self {
        let name_field = cx.new(|cx| {
            TextField::new(cx)
                .compact()
                .icon("plug")
                .placeholder("Production PostgreSQL")
        });
        let id_field = cx.new(|cx| {
            TextField::new(cx)
                .compact()
                .icon("file")
                .placeholder("postgres")
        });
        let url_field = cx.new(|cx| {
            TextField::new(cx)
                .compact()
                .icon("terminal")
                .placeholder("http://127.0.0.1:9187/metrics")
        });
        let include_field = cx.new(|cx| {
            TextField::new(cx)
                .compact()
                .placeholder("pg_up, pg_stat_database_ (empty = all)")
        });
        let max_series_field = cx.new(|cx| TextField::new(cx).compact().placeholder("200"));

        let name_sub = cx.subscribe(&name_field, |this, _, event: &TextFieldEvent, cx| {
            if let TextFieldEvent::Changed(text) = event {
                this.name = text.clone();
                if !this.editing && !this.id_touched {
                    let slug = slugify_source_id(text);
                    this.id = slug.clone().into();
                    this.id_field
                        .update(cx, |field, cx| field.set_text(slug, cx));
                }
                this.error = None;
                cx.notify();
            }
        });
        let id_sub = cx.subscribe(&id_field, |this, _, event: &TextFieldEvent, cx| {
            if let TextFieldEvent::Changed(text) = event {
                if this.editing {
                    return;
                }
                if text.as_ref() != this.id.as_ref() {
                    this.id_touched = true;
                }
                this.id = text.clone();
                this.error = None;
                cx.notify();
            }
        });
        let url_sub = cx.subscribe(&url_field, |this, _, event: &TextFieldEvent, cx| {
            if let TextFieldEvent::Changed(text) = event {
                this.url = text.clone();
                this.error = None;
                cx.notify();
            }
        });
        let include_sub = cx.subscribe(&include_field, |this, _, event: &TextFieldEvent, cx| {
            if let TextFieldEvent::Changed(text) = event {
                this.include = text.clone();
                this.error = None;
                cx.notify();
            }
        });
        let max_sub = cx.subscribe(&max_series_field, |this, _, event: &TextFieldEvent, cx| {
            if let TextFieldEvent::Changed(text) = event {
                this.max_series = text.clone();
                this.error = None;
                cx.notify();
            }
        });

        Self {
            open: false,
            editing: false,
            expected_hash: None,
            existing_widgets: Vec::new(),
            id_touched: false,
            focus: cx.focus_handle(),
            preset: None,
            interval_secs: DEFAULT_INTERVAL_SECS,
            enabled: true,
            name_field,
            id_field,
            url_field,
            include_field,
            max_series_field,
            name: SharedString::default(),
            id: SharedString::default(),
            url: SharedString::default(),
            include: SharedString::default(),
            max_series: DEFAULT_MAX_SERIES.to_string().into(),
            probe: ProbeState::Idle,
            saving: false,
            error: None,
            on_saved: Box::new(on_saved),
            _subscriptions: [name_sub, id_sub, url_sub, include_sub, max_sub],
        }
    }

    pub fn show_new(
        &mut self,
        preset: Option<&SourcePreset>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open = true;
        self.editing = false;
        self.expected_hash = None;
        self.existing_widgets.clear();
        self.id_touched = false;
        self.saving = false;
        self.probe = ProbeState::Idle;
        self.error = None;
        self.enabled = true;
        self.max_series = DEFAULT_MAX_SERIES.to_string().into();
        self.max_series_field
            .update(cx, |f, cx| f.set_text(DEFAULT_MAX_SERIES.to_string(), cx));
        self.id_field.update(cx, |f, cx| f.set_text("", cx));

        if let Some(preset) = preset {
            self.apply_preset(preset, cx);
        } else {
            self.preset = Some("custom".into());
            self.interval_secs = DEFAULT_INTERVAL_SECS;
            self.name = SharedString::default();
            self.id = SharedString::default();
            self.url = "http://127.0.0.1:9090/metrics".into();
            self.include = SharedString::default();
            self.name_field.update(cx, |f, cx| f.set_text("", cx));
            self.url_field
                .update(cx, |f, cx| f.set_text("http://127.0.0.1:9090/metrics", cx));
            self.include_field.update(cx, |f, cx| f.set_text("", cx));
        }
        self.focus.focus(window, cx);
        cx.notify();
    }

    pub fn show_edit(
        &mut self,
        spec: SourceSpec,
        content_hash: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open = true;
        self.editing = true;
        self.expected_hash = Some(content_hash);
        self.existing_widgets = spec.widgets.clone();
        self.id_touched = true;
        self.saving = false;
        self.probe = ProbeState::Idle;
        self.error = None;
        self.preset = spec.preset.clone();
        self.interval_secs = spec.interval_secs;
        self.enabled = spec.enabled;

        let include_joined = spec.include.join(", ");
        let max_str = spec.max_series.to_string();

        self.name = spec.name.clone().into();
        self.id = spec.id.clone().into();
        self.url = spec.url.clone().into();
        self.include = include_joined.clone().into();
        self.max_series = max_str.clone().into();

        self.name_field
            .update(cx, |f, cx| f.set_text(spec.name, cx));
        self.id_field.update(cx, |f, cx| f.set_text(spec.id, cx));
        self.url_field.update(cx, |f, cx| f.set_text(spec.url, cx));
        self.include_field
            .update(cx, |f, cx| f.set_text(include_joined, cx));
        self.max_series_field
            .update(cx, |f, cx| f.set_text(max_str, cx));

        self.focus.focus(window, cx);
        cx.notify();
    }

    fn apply_preset(&mut self, preset: &SourcePreset, cx: &mut Context<Self>) {
        self.preset = Some(preset.id.to_owned());
        self.interval_secs = preset.interval_secs;
        let include = preset.include.join(", ");
        let default_name = if preset.id == "custom" {
            ""
        } else {
            preset.label
        };
        self.name = default_name.to_owned().into();
        self.id_touched = false;
        let slug = if default_name.is_empty() {
            String::new()
        } else {
            slugify_source_id(default_name)
        };
        self.id = slug.clone().into();
        self.url = preset.default_url.to_owned().into();
        self.include = include.clone().into();
        self.probe = ProbeState::Idle;
        self.error = None;

        self.name_field
            .update(cx, |f, cx| f.set_text(default_name.to_owned(), cx));
        self.id_field.update(cx, |f, cx| f.set_text(slug, cx));
        self.url_field
            .update(cx, |f, cx| f.set_text(preset.default_url.to_owned(), cx));
        self.include_field
            .update(cx, |f, cx| f.set_text(include, cx));
        cx.notify();
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        self.open = false;
        self.saving = false;
        self.probe = ProbeState::Idle;
        self.error = None;
        cx.notify();
    }

    fn draft_spec(&self) -> Result<SourceSpec, String> {
        let max_series = self
            .max_series
            .trim()
            .parse::<u32>()
            .map_err(|_| "Max series must be a number between 1 and 500".to_owned())?;
        let include: Vec<String> = self
            .include
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect();
        Ok(SourceSpec {
            id: self.id.trim().to_owned(),
            name: self.name.trim().to_owned(),
            preset: self.preset.clone(),
            url: self.url.trim().to_owned(),
            interval_secs: self.interval_secs,
            enabled: self.enabled,
            include,
            max_series,
            widgets: self.existing_widgets.clone(),
        })
    }

    fn append_include_prefix(&mut self, prefix: &str, cx: &mut Context<Self>) {
        let mut items: Vec<String> = self
            .include
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect();
        if !items.iter().any(|existing| existing == prefix) {
            items.push(prefix.to_owned());
            let joined = items.join(", ");
            self.include = joined.clone().into();
            self.include_field
                .update(cx, |field, cx| field.set_text(joined, cx));
            cx.notify();
        }
    }

    fn run_probe(&mut self, cx: &mut Context<Self>) {
        let spec = match self.draft_spec() {
            Ok(spec) => spec,
            Err(err) => {
                self.error = Some(err);
                cx.notify();
                return;
            }
        };
        let backend = cx.global::<Hub>().backend();
        self.probe = ProbeState::Running;
        self.error = None;
        cx.notify();

        let task = cx
            .background_executor()
            .spawn(async move { backend.test_source(spec) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.probe = match result {
                    Ok(probe) => ProbeState::Done(probe),
                    Err(err) => ProbeState::Failed(err.to_string()),
                };
                cx.notify();
            });
        })
        .detach();
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        if self.saving {
            return;
        }
        let spec = match self.draft_spec() {
            Ok(spec) => spec,
            Err(err) => {
                self.error = Some(err);
                cx.notify();
                return;
            }
        };
        let id = spec.id.clone();
        let expected_hash = self.expected_hash.clone();
        let backend = cx.global::<Hub>().backend();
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
                        if !this.editing {
                            // Its charts are what one wants to see next.
                            AppConfig::update(cx, |app| app.sources.selected = Some(id));
                        }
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

impl Render for SourceEditorModal {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let presence = presence("source-editor-presence", self.open, window, cx);
        let this = cx.weak_entity();
        let scheme = Theme::of(cx);
        let host_name = servers::active_server(cx).name;
        let active_hint = self
            .preset
            .as_deref()
            .and_then(find_preset)
            .map(|preset| preset.hint);
        let title = if self.editing {
            "Edit source"
        } else {
            "Add source"
        };
        let test_label = format!("Test on {host_name}");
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
                let test_ref = this.clone();
                let save_ref = this.clone();
                let toggle_ref = this.clone();

                let mut body = div().flex().flex_col().gap_3();

                if !self.editing {
                    let chips = SOURCE_PRESETS.iter().map(|preset| {
                        let selected = self.preset.as_deref() == Some(preset.id);
                        let preset_ref = this.clone();
                        let preset_copy = *preset;
                        let selector_id = preset.id;
                        div()
                            .debug_selector(move || format!("preset-{selector_id}"))
                            .child(
                                Chip::new(
                                    SharedString::from(format!("preset-{}", preset.id)),
                                    preset.label,
                                )
                                .filter(selected)
                                .on_click(move |_, _, cx| {
                                    let _ = preset_ref
                                        .update(cx, |this, cx| this.apply_preset(&preset_copy, cx));
                                }),
                            )
                    });
                    body = body.child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1p5()
                            .child(label("Preset", scheme.on_surface))
                            .child(div().flex().flex_wrap().gap_1p5().children(chips))
                            .children(active_hint.map(|hint| {
                                div()
                                    .type_style(type_scale::BODY_SMALL)
                                    .text_color(scheme.on_surface_variant)
                                    .child(hint)
                            })),
                    );
                }

                let id_display = format!("sources.d/{}.toml", self.id.trim());
                body = body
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
                                    .child(label("Name", scheme.on_surface))
                                    .child(self.name_field.clone()),
                            )
                            .child(
                                div()
                                    .w(px(170.))
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .child(label("File ID", scheme.on_surface))
                                    .when(self.editing, |col| {
                                        col.child(
                                            div()
                                                .h(px(36.))
                                                .px_2p5()
                                                .rounded(corner::S)
                                                .bg(scheme.surface_container_highest)
                                                .flex()
                                                .items_center()
                                                .type_style(type_scale::BODY_SMALL)
                                                .text_color(scheme.on_surface_variant)
                                                .truncate()
                                                .child(id_display.clone()),
                                        )
                                    })
                                    .when(!self.editing, |col| col.child(self.id_field.clone())),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(label("Endpoint URL (HTTP)", scheme.on_surface))
                            .child(self.url_field.clone()),
                    )
                    .child(
                        div()
                            .flex()
                            .items_end()
                            .gap_3()
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .child(label("Interval", scheme.on_surface))
                                    .child(div().flex().gap_1().children(
                                        INTERVAL_CHOICES.iter().map(|&secs| {
                                            let selected = self.interval_secs == secs;
                                            let interval_ref = this.clone();
                                            Chip::new(
                                                SharedString::from(format!("interval-{secs}")),
                                                format!("{secs}s"),
                                            )
                                            .filter(selected)
                                            .on_click(
                                                move |_, _, cx| {
                                                    let _ = interval_ref.update(cx, |this, cx| {
                                                        this.interval_secs = secs;
                                                        cx.notify();
                                                    });
                                                },
                                            )
                                        }),
                                    )),
                            )
                            .child(
                                div()
                                    .w(px(110.))
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .child(label("Max series", scheme.on_surface))
                                    .child(self.max_series_field.clone()),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .h(px(36.))
                                    .child(label("Enabled", scheme.on_surface))
                                    .child(Switch::new("source-enabled", self.enabled).on_toggle(
                                        move |on, _, cx| {
                                            let _ = toggle_ref.update(cx, |this, cx| {
                                                this.enabled = on;
                                                cx.notify();
                                            });
                                        },
                                    )),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(label(
                                "Include prefixes (comma-separated)",
                                scheme.on_surface,
                            ))
                            .child(self.include_field.clone()),
                    )
                    .child(probe_box(&self.probe, this.clone(), cx))
                    .children(self.error.clone().map(|error| {
                        div()
                            .type_style(type_scale::BODY_SMALL)
                            .text_color(scheme.error)
                            .child(error)
                    }));

                Modal::new("source-editor-dialog", title, move |_, cx| {
                    let _ = dismiss.update(cx, |this, cx| this.close(cx));
                })
                .width(Self::WIDTH)
                .presence(presence)
                .emblem(Emblem::new(
                    "source-editor-emblem",
                    "plug",
                    ShapeName::Cookie7,
                ))
                .child(body)
                .action(
                    Button::new("test-source", test_label)
                        .text()
                        .disabled(matches!(self.probe, ProbeState::Running))
                        .on_click(move |_, _, cx| {
                            let _ = test_ref.update(cx, |this, cx| this.run_probe(cx));
                        }),
                )
                .action(
                    Button::new("cancel-source", "Cancel")
                        .text()
                        .on_click(move |_, _, cx| {
                            let _ = cancel.update(cx, |this, cx| this.close(cx));
                        }),
                )
                .action(
                    div().debug_selector(|| "save-source".into()).child(
                        Button::new("save-source", save_label)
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

fn label(text: &'static str, color: gpui::Hsla) -> impl IntoElement {
    div()
        .type_style(type_scale::LABEL_MEDIUM)
        .text_color(color)
        .child(text)
}

fn probe_box(
    probe: &ProbeState,
    modal: gpui::WeakEntity<SourceEditorModal>,
    cx: &gpui::App,
) -> impl IntoElement + use<> {
    let scheme = Theme::of(cx);
    match probe {
        ProbeState::Idle => div().into_any_element(),
        ProbeState::Running => div()
            .px_3()
            .py_2()
            .rounded(corner::M)
            .bg(scheme.surface_container_highest)
            .type_style(type_scale::BODY_SMALL)
            .text_color(scheme.on_surface_variant)
            .child("Probing endpoint from host…")
            .into_any_element(),
        ProbeState::Failed(err) => div()
            .px_3()
            .py_2()
            .rounded(corner::M)
            .bg(scheme.error_container)
            .type_style(type_scale::BODY_SMALL)
            .text_color(scheme.on_error_container)
            .child(format!("Probe failed: {err}"))
            .into_any_element(),
        ProbeState::Done(result) if !result.ok => div()
            .px_3()
            .py_2()
            .rounded(corner::M)
            .bg(scheme.error_container)
            .type_style(type_scale::BODY_SMALL)
            .text_color(scheme.on_error_container)
            .child(
                result
                    .error
                    .clone()
                    .unwrap_or_else(|| "Endpoint unreachable".into()),
            )
            .into_any_element(),
        ProbeState::Done(result) => {
            let summary = format!(
                "HTTP {} · {} ms · {} series{}",
                result.http_status.unwrap_or(200),
                result.latency_ms,
                result.series_count,
                if result.truncated { " (truncated)" } else { "" }
            );
            let chips = result.sample_metrics.iter().take(12).map(|metric| {
                let name = metric.clone();
                let click_name = metric.clone();
                let modal = modal.clone();
                Chip::new(SharedString::from(format!("probe-{name}")), name).on_click(
                    move |_, _, cx| {
                        let _ = modal.update(cx, |this, cx| {
                            this.append_include_prefix(&click_name, cx);
                        });
                    },
                )
            });
            div()
                .px_3()
                .py_2()
                .rounded(corner::M)
                .bg(scheme.secondary_container)
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .type_style(type_scale::LABEL_MEDIUM)
                        .text_color(scheme.on_secondary_container)
                        .child(summary),
                )
                .when(!result.sample_metrics.is_empty(), |box_div| {
                    box_div.child(div().flex().flex_wrap().gap_1().children(chips))
                })
                .into_any_element()
        }
    }
}
