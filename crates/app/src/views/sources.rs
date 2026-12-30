//! External Prometheus sources page (`sources.d/*.toml`): every source with a switch, and below them
//! what the selected one measures. That is a chart for each metric, unless its user chose other
//! `[[widgets]]`, which are in `sources.d/<id>.toml`, or a list of all metrics.

use std::collections::HashSet;

use gpui::{
    App, Context, Div, Entity, Hsla, IntoElement, Pixels, Render, SharedString, Size,
    StyleRefinement, Subscription, WeakEntity, Window, div, prelude::*, px, size,
};
use monitor_core::{
    BrokenSourceFile, ExternalSourcesSnapshot, MetricKind, SOURCE_PRESETS, SourceHealth,
    SourceMetric, SourceReading, SourceWidget, SourcesList, StoredSource, WidgetKind, WidgetWidth,
    is_status_metric, split_metric_unit, synthesize_auto_widgets,
};
use monitor_design::{
    Button, ChartClass, ClickMenu, Connected, EmblemState, IconButton, SEAM, Segment,
    SegmentedButtons, StackedBar, Switch, TabularNumbers, Theme, TypeScaleExt, corner,
    series_color, type_scale,
};

use super::{
    amount,
    chart::PADDING,
    page::{Heading, adaptive, list_area, list_row, toggle, toggles},
    source_chart::{SourceCard, matching, measured, metric_names, sparkline},
    source_editor::SourceEditorModal,
    status::{natural_height, status, status_chart},
    widget_editor::WidgetEditorModal,
};
use crate::{
    backend::ConnectionState,
    config::{AppConfig, SourcesConfig, SourcesTab},
    hub::{ChartClock, Hub, TopicSubscription},
    layout::Page,
    servers,
    time_machine::TimeMachine,
};

const TWO_COL_BREAKPOINT: Pixels = px(560.);
const CARD_GAP: Pixels = px(12.);

impl SourcesTab {
    const ALL: [Self; 2] = [Self::Dashboard, Self::Raw];

    fn label(self) -> &'static str {
        match self {
            Self::Dashboard => "Charts",
            Self::Raw => "All metrics",
        }
    }
}

/// A source as the page lists it: what is configured, and what was last measured.
#[derive(Clone)]
struct SourceEntry<'a> {
    id: &'a str,
    name: &'a str,
    url: &'a str,
    interval_secs: u32,
    enabled: bool,
    /// `None` until its first scrape.
    reading: Option<&'a SourceReading>,
    /// `None` in the past, or if the host does not say how it is configured.
    stored: Option<&'a StoredSource>,
}

impl<'a> SourceEntry<'a> {
    fn recorded(reading: &'a SourceReading) -> Self {
        Self {
            id: &reading.id,
            name: &reading.name,
            url: &reading.url,
            interval_secs: reading.interval_secs,
            enabled: reading.health != SourceHealth::Disabled,
            reading: Some(reading),
            stored: None,
        }
    }

    /// All that were recorded at a past moment, or all that are configured now. The latter are there
    /// before their first scrape, and also while they are off.
    fn all(
        snapshot: Option<&'a ExternalSourcesSnapshot>,
        list: &'a SourcesList,
        in_past: bool,
    ) -> Vec<Self> {
        let readings = snapshot.map_or(&[][..], |snapshot| &snapshot.sources);
        if in_past || list.sources.is_empty() {
            return readings.iter().map(Self::recorded).collect();
        }
        list.sources
            .iter()
            .map(|stored| Self {
                id: &stored.spec.id,
                name: &stored.spec.name,
                url: &stored.spec.url,
                interval_secs: stored.spec.interval_secs,
                enabled: stored.spec.enabled,
                // One from before it was turned on says nothing about it.
                reading: readings.iter().find(|reading| {
                    reading.id == stored.spec.id && reading.health != SourceHealth::Disabled
                }),
                stored: Some(stored),
            })
            .collect()
    }

    fn status(&self) -> String {
        if !self.enabled {
            return "Off".into();
        }
        match self.reading.map(|reading| &reading.health) {
            Some(SourceHealth::Up {
                latency_ms,
                truncated,
                ..
            }) => {
                let truncated = if *truncated {
                    " · too many series, some left out"
                } else {
                    ""
                };
                format!("Up · {latency_ms} ms{truncated}")
            }
            Some(SourceHealth::Down { reason, .. }) => format!("Down · {reason}"),
            Some(SourceHealth::Disabled) | None => "Waiting for the first reading".into(),
        }
    }
}

/// Shows the configured external Prometheus sources, and the charts or metrics of one of them.
pub struct SourcesPage {
    snapshot: TopicSubscription<ExternalSourcesSnapshot>,
    editor: Entity<SourceEditorModal>,
    widget_editor: Entity<WidgetEditorModal>,
    /// The charts being shown.
    cards: Vec<Entity<SourceCard>>,
    list: SourcesList,
    list_error: Option<String>,
    loading_list: bool,
    /// Those being turned on or off, until the host has saved it.
    switching: HashSet<String>,
    loaded_server_id: String,
    _hub_connection: Subscription,
    _config: Subscription,
    _time: Subscription,
}

impl SourcesPage {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let hub = cx.global::<Hub>().clone();
        let connection = hub.connection();
        let time = TimeMachine::global(cx);
        let page_for_source = cx.weak_entity();
        let editor = cx.new(|cx| {
            SourceEditorModal::new(
                move |cx| {
                    let _ = page_for_source.update(cx, |this, cx| this.refresh_list(cx));
                },
                cx,
            )
        });
        let page_for_widget = cx.weak_entity();
        let widget_editor = cx.new(|cx| {
            WidgetEditorModal::new(
                move |cx| {
                    let _ = page_for_widget.update(cx, |this, cx| this.refresh_list(cx));
                },
                cx,
            )
        });

        let mut this = Self {
            snapshot: hub.subscribe(cx),
            editor,
            widget_editor,
            cards: Vec::new(),
            list: SourcesList::default(),
            list_error: None,
            loading_list: false,
            switching: HashSet::new(),
            loaded_server_id: cx.global::<AppConfig>().servers.selected.clone(),
            _hub_connection: cx.observe(&connection, |this, conn, cx| {
                if *conn.read(cx) == ConnectionState::Connected {
                    this.refresh_list(cx);
                }
                cx.notify();
            }),
            _config: cx.observe_global::<AppConfig>(|this, cx| {
                let selected = cx.global::<AppConfig>().servers.selected.clone();
                if selected != this.loaded_server_id {
                    this.loaded_server_id = selected;
                    let hub = cx.global::<Hub>().clone();
                    this.snapshot = hub.subscribe(cx);
                    let conn = hub.connection();
                    this._hub_connection = cx.observe(&conn, |this, conn, cx| {
                        if *conn.read(cx) == ConnectionState::Connected {
                            this.refresh_list(cx);
                        }
                        cx.notify();
                    });
                    this.refresh_list(cx);
                }
                cx.notify();
            }),
            _time: cx.observe(&time, |_, _, cx| cx.notify()),
        };
        this.refresh_list(cx);
        this
    }

    fn refresh_list(&mut self, cx: &mut Context<Self>) {
        let hub = cx.global::<Hub>().clone();
        if hub.connection_state(cx) != ConnectionState::Connected {
            return;
        }
        let backend = hub.backend();
        self.loading_list = true;
        self.list_error = None;
        let task = cx
            .background_executor()
            .spawn(async move { backend.list_sources() });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.loading_list = false;
                match result {
                    Ok(list) => {
                        this.list = list;
                        this.list_error = None;
                    }
                    Err(err) => {
                        this.list_error = Some(err.to_string());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Turns a source on or off. The switch moves at once, and back if the host refuses.
    fn set_enabled(&mut self, id: String, enabled: bool, cx: &mut Context<Self>) {
        let Some(stored) = self.list.sources.iter_mut().find(|it| it.spec.id == id) else {
            return;
        };
        if !self.switching.insert(id.clone()) {
            return;
        }
        stored.spec.enabled = enabled;
        let spec = stored.spec.clone();
        let expected_hash = Some(stored.content_hash.clone());
        self.list_error = None;
        cx.notify();

        let backend = cx.global::<Hub>().backend();
        let task = cx
            .background_executor()
            .spawn(async move { backend.upsert_source(expected_hash, spec) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.switching.remove(&id);
                let stored = this.list.sources.iter_mut().find(|it| it.spec.id == id);
                match (result, stored) {
                    (Ok(hash), Some(stored)) => stored.content_hash = hash,
                    (Ok(_), None) => {}
                    (Err(error), stored) => {
                        if let Some(stored) = stored {
                            stored.spec.enabled = !enabled;
                        }
                        this.list_error = Some(error.to_string());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn delete_target(&mut self, target: String, cx: &mut Context<Self>) {
        let backend = cx.global::<Hub>().backend();
        let task = cx
            .background_executor()
            .spawn(async move { backend.delete_source(target) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| match result {
                Ok(()) => this.refresh_list(cx),
                Err(err) => {
                    this.list_error = Some(err.to_string());
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn save_widgets(
        &mut self,
        stored: StoredSource,
        widgets: Vec<SourceWidget>,
        cx: &mut Context<Self>,
    ) {
        let mut spec = stored.spec;
        spec.widgets = widgets;
        let expected_hash = Some(stored.content_hash);
        let backend = cx.global::<Hub>().backend();
        let task = cx
            .background_executor()
            .spawn(async move { backend.upsert_source(expected_hash, spec) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| match result {
                Ok(_) => this.refresh_list(cx),
                Err(err) => {
                    this.list_error = Some(err.to_string());
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn content(&mut self, size: Size<Pixels>, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let config = cx.global::<AppConfig>().sources.clone();
        let snapshot = self.snapshot.latest(cx);
        let in_past = TimeMachine::global(cx).read(cx).moment().is_some();
        let hub = cx.global::<Hub>();
        let connected = hub.connection_state(cx) == ConnectionState::Connected;
        let can_manage = !in_past && connected && hub.can_configure_sources();
        let host_name = servers::active_server(cx).name;
        let scheme = *Theme::of(cx);

        let entries = SourceEntry::all(snapshot.as_deref(), &self.list, in_past);
        let active = config
            .selected
            .as_deref()
            .and_then(|id| entries.iter().find(|entry| entry.id == id))
            .or(entries.first());

        let this = cx.weak_entity();
        let add_ref = this.clone();
        let refresh_ref = this.clone();

        let header_actions = div()
            .flex()
            .flex_none()
            .items_center()
            .gap_1()
            .child(
                IconButton::new("refresh-sources", "refresh")
                    .tooltip("Refresh sources")
                    .disabled(in_past || !connected || self.loading_list)
                    .on_click(move |_, _, cx| {
                        let _ = refresh_ref.update(cx, |this, cx| this.refresh_list(cx));
                    }),
            )
            .child(
                div().debug_selector(|| "add-source".into()).child(
                    Button::new("add-source", "Add source")
                        .filled()
                        .disabled(!can_manage)
                        .on_click(move |_, window, cx| {
                            let _ = add_ref.update(cx, |this, cx| {
                                this.editor
                                    .update(cx, |editor, cx| editor.show_new(None, window, cx));
                            });
                        }),
                ),
            );

        let mut scroll_body = div()
            .id("sources-scroll")
            .size_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                Heading {
                    page: Page::Sources,
                    state: page_state(snapshot.as_deref(), !self.list.broken.is_empty()),
                    details: vec![summary_line(
                        &host_name,
                        snapshot.is_some().then_some(&entries),
                        self.list.broken.len(),
                        in_past,
                    )],
                    value: Some(header_actions.into_any_element()),
                }
                .element(size.width, cx),
            );

        if let Some(err) = &self.list_error {
            scroll_body = scroll_body.child(
                div()
                    .px_3()
                    .py_2()
                    .rounded(corner::M)
                    .bg(scheme.error_container)
                    .type_style(type_scale::BODY_SMALL)
                    .text_color(scheme.on_error_container)
                    .child(err.clone()),
            );
        }

        if !in_past && !self.list.broken.is_empty() {
            scroll_body = scroll_body.child(broken_files_section(
                &self.list.broken,
                can_manage,
                this.clone(),
                cx,
            ));
        }

        if let Some(active) = active {
            scroll_body = scroll_body.child(source_rows(
                &entries,
                active.id,
                &self.switching,
                can_manage,
                &this,
                cx,
            ));
            let is_charted = config.tab == SourcesTab::Dashboard && active.enabled;
            let widgets = active.reading.filter(|_| is_charted).map(|reading| {
                let widgets = effective_widgets(reading, active.stored);
                follow_widgets(&mut self.cards, &reading.id, &widgets, cx);
                widgets
            });
            scroll_body = match active.reading {
                _ if !active.enabled => {
                    scroll_body.child(source_off_card(active, can_manage, this, cx))
                }
                Some(reading) => {
                    let is_down = matches!(reading.health, SourceHealth::Down { .. });
                    let has_metrics = !reading.metrics.is_empty();
                    scroll_body
                        // Above the charts, which show what was measured before.
                        .when(is_down, |body| body.child(source_down_card(reading, cx)))
                        .when(!is_down && !has_metrics, |body| {
                            body.child(notice(
                                "It answered without any metrics",
                                "Check its endpoint, and which prefixes it includes.",
                                cx,
                            ))
                        })
                        .when(has_metrics, |body| {
                            let toolbar =
                                toolbar(reading, active.stored, &config, can_manage, &this, cx);
                            body.child(toolbar).child(match widgets {
                                Some(widgets) => dashboard_grid(
                                    reading,
                                    active.stored,
                                    &widgets,
                                    &self.cards,
                                    size.width,
                                    can_manage,
                                    this,
                                    self.snapshot.clock(cx),
                                    cx,
                                ),
                                None => raw_metrics_card(
                                    reading,
                                    active.stored,
                                    config.sparklines,
                                    can_manage,
                                    this,
                                    cx,
                                ),
                            })
                        })
                }
                None => scroll_body.child(notice(
                    "Waiting for the first reading",
                    "Its charts appear here by themselves.",
                    cx,
                )),
            };
        } else if self.list.broken.is_empty() {
            scroll_body = scroll_body.child(empty_state(&host_name, in_past, can_manage, this, cx));
        }

        div()
            .relative()
            .size_full()
            .child(scroll_body)
            .child(self.editor.clone())
            .child(self.widget_editor.clone())
    }
}

impl Render for SourcesPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        adaptive(cx, Self::content)
    }
}

fn unique_metric_families(reading: &SourceReading) -> Vec<String> {
    let mut families = Vec::new();
    for m in &reading.metrics {
        if !families.iter().any(|f| f == &m.name) {
            families.push(m.name.clone());
        }
    }
    families
}

fn effective_widgets(reading: &SourceReading, stored: Option<&StoredSource>) -> Vec<SourceWidget> {
    match stored.filter(|s| !s.spec.widgets.is_empty()) {
        Some(stored) => stored.spec.widgets.clone(),
        None => synthesize_auto_widgets(reading),
    }
}

/// Keeps the charts of the widgets that are still there, so that they go on sliding.
fn follow_widgets(
    cards: &mut Vec<Entity<SourceCard>>,
    source: &str,
    widgets: &[SourceWidget],
    cx: &mut App,
) {
    let previous = std::mem::take(cards);
    let widgets = widgets.iter().enumerate();
    for (index, widget) in widgets.filter(|(_, it)| SourceCard::has_history(it.kind)) {
        let is_same = |card: &&Entity<SourceCard>| card.read(cx).is_of(source, index, widget);
        let card = previous.iter().find(is_same).cloned();
        cards.push(card.unwrap_or_else(|| {
            cx.new(|cx| SourceCard::new(source.to_owned(), index, widget.clone(), cx))
        }));
    }
}

/// Every source, with its state, its switch and what else can be done with it. A click selects it.
fn source_rows(
    entries: &[SourceEntry],
    active: &str,
    switching: &HashSet<String>,
    can_manage: bool,
    page: &WeakEntity<SourcesPage>,
    cx: &App,
) -> Div {
    let scheme = Theme::of(cx);
    let rows = entries.iter().enumerate().map(|(index, entry)| {
        let id = entry.id.to_owned();
        let is_active = entry.id == active;
        let dot = match entry.reading.map(|reading| &reading.health) {
            _ if !entry.enabled => scheme.outline,
            Some(SourceHealth::Up { .. }) => scheme.primary,
            Some(SourceHealth::Down { .. }) => scheme.error,
            Some(SourceHealth::Disabled) | None => scheme.outline,
        };
        let (background, text, details) = if is_active {
            (
                scheme.secondary_container,
                scheme.on_secondary_container,
                scheme.on_secondary_container,
            )
        } else {
            (
                scheme.surface_container_high,
                scheme.on_surface,
                scheme.on_surface_variant,
            )
        };
        let texts = div()
            .flex_1()
            .min_w_0()
            .child(
                div()
                    .truncate()
                    .type_style(type_scale::TITLE_SMALL)
                    .text_color(text)
                    .child(entry.name.to_owned()),
            )
            .child(
                div()
                    .truncate()
                    .type_style(type_scale::BODY_SMALL)
                    .text_color(details)
                    .child(format!(
                        "{} · every {} s · {}",
                        entry.status(),
                        entry.interval_secs,
                        entry.url
                    )),
            );
        let actions = entry.stored.filter(|_| can_manage).map(|stored| {
            let stored = stored.clone();
            let (edit_page, delete_page) = (page.clone(), page.clone());
            let delete_id = id.clone();
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap_1()
                .child(
                    IconButton::new(SharedString::from(format!("edit-src-{id}")), "pen")
                        .tooltip("Edit source")
                        .on_click(move |_, window, cx| {
                            let stored = stored.clone();
                            let _ = edit_page.update(cx, |this, cx| {
                                this.editor.update(cx, |editor, cx| {
                                    editor.show_edit(stored.spec, stored.content_hash, window, cx);
                                });
                            });
                        }),
                )
                .child(
                    IconButton::new(SharedString::from(format!("del-src-{id}")), "trash")
                        .tooltip("Delete source")
                        .on_click(move |_, _, cx| {
                            let _ = delete_page.update(cx, |this, cx| {
                                this.delete_target(delete_id.clone(), cx);
                            });
                        }),
                )
        });
        let switch = {
            let (page, id) = (page.clone(), id.clone());
            let is_free = can_manage && entry.stored.is_some() && !switching.contains(entry.id);
            div()
                .flex_none()
                .debug_selector(|| format!("switch-source-{}", entry.id))
                .child(
                    Switch::new(
                        SharedString::from(format!("switch-src-{id}")),
                        entry.enabled,
                    )
                    .disabled(!is_free)
                    .on_toggle(move |on, _, cx| {
                        let _ = page.update(cx, |this, cx| this.set_enabled(id.clone(), on, cx));
                    }),
                )
        };
        div()
            .id(SharedString::from(format!("source-row-{id}")))
            .debug_selector(|| format!("select-source-{}", entry.id))
            .px_4()
            .py_2p5()
            .bg(background)
            .connected(index, entries.len(), 1)
            .cursor_pointer()
            .flex()
            .items_center()
            .gap_3()
            .on_click(move |_, _, cx| {
                let id = id.clone();
                AppConfig::update(cx, |app| app.sources.selected = Some(id));
            })
            .child(div().flex_none().size(px(10.)).rounded_full().bg(dot))
            .child(texts)
            .children(actions)
            .child(switch)
    });
    div().flex().flex_none().flex_col().gap(SEAM).children(rows)
}

/// What to show of the selected source, and how.
fn toolbar(
    reading: &SourceReading,
    stored: Option<&StoredSource>,
    config: &SourcesConfig,
    can_manage: bool,
    page: &WeakEntity<SourcesPage>,
    _: &App,
) -> Div {
    let selected = SourcesTab::ALL.iter().position(|tab| *tab == config.tab);
    let tabs = div().debug_selector(|| "sources-tabs".into()).child(
        SegmentedButtons::new(
            "sources-tabs",
            SourcesTab::ALL.map(|tab| Segment::label(tab.label())),
            selected.unwrap_or(0),
        )
        .on_change(|index, _, cx| {
            if let Some(&tab) = SourcesTab::ALL.get(index) {
                AppConfig::update(cx, |app| app.sources.tab = tab);
            }
        }),
    );
    let options = match config.tab {
        SourcesTab::Dashboard => toggles([
            toggle("Grid", config.chart.grid, |app, on| {
                app.sources.chart.grid = on;
            }),
            toggle("Dots", config.chart.dots, |app, on| {
                app.sources.chart.dots = on;
            }),
        ]),
        SourcesTab::Raw => toggles([toggle("Sparklines", config.sparklines, |app, on| {
            app.sources.sparklines = on;
        })]),
    };
    let editable = stored.filter(|_| can_manage && config.tab == SourcesTab::Dashboard);
    let reset = editable
        .filter(|stored| !stored.spec.widgets.is_empty())
        .map(|stored| {
            let (stored, page) = (stored.clone(), page.clone());
            Button::new("reset-widgets", "Automatic layout")
                .text()
                .on_click(move |_, _, cx| {
                    let stored = stored.clone();
                    let _ = page.update(cx, |this, cx| this.save_widgets(stored, Vec::new(), cx));
                })
        });
    let add = editable.map(|stored| {
        let (stored, page) = (stored.clone(), page.clone());
        let seed = effective_widgets(reading, Some(&stored));
        let available = unique_metric_families(reading);
        div().debug_selector(|| "add-widget".into()).child(
            Button::new("add-widget", "Add chart")
                .tonal()
                .on_click(move |_, window, cx| {
                    let (stored, seed, available) =
                        (stored.clone(), seed.clone(), available.clone());
                    let _ = page.update(cx, |this, cx| {
                        this.widget_editor.update(cx, |editor, cx| {
                            editor.show_new(stored, seed, available, None, window, cx);
                        });
                    });
                }),
        )
    });
    div()
        .flex()
        .flex_none()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap_2()
        .child(tabs)
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .child(options)
                .children(reset)
                .children(add),
        )
}

#[allow(clippy::too_many_arguments)]
fn dashboard_grid(
    reading: &SourceReading,
    stored: Option<&StoredSource>,
    widgets: &[SourceWidget],
    cards: &[Entity<SourceCard>],
    width: Pixels,
    can_manage: bool,
    page: WeakEntity<SourcesPage>,
    clock: ChartClock,
    cx: &App,
) -> Div {
    let columns: u16 = if width >= TWO_COL_BREAKPOINT { 2 } else { 1 };
    let available = unique_metric_families(reading);
    let mut with_history = cards.iter();

    let cards = widgets.iter().enumerate().map(|(index, widget)| {
        let matched = matching(reading, widget);
        let span = if widget.width == WidgetWidth::Full && columns == 2 {
            2
        } else {
            1
        };
        let gaps = CARD_GAP * f32::from(columns - span);
        let width = (width - gaps) * (f32::from(span) / f32::from(columns));
        let card = if is_status(widget, &matched) {
            // It is not needed, but the next one is of another widget.
            if SourceCard::has_history(widget.kind) {
                with_history.next();
            }
            status_widget_card(index, widget, reading, &matched, width, clock, cx).flex_1()
        } else if widget.kind == WidgetKind::Breakdown {
            breakdown_widget_card(index, widget, &matched, cx).flex_1()
        } else {
            let height = SourceCard::min_height(widget, &matched, width);
            let style = StyleRefinement::default().w_full().flex_1().min_h(height);
            let card = with_history.next().cloned();
            // As a cached view has no size of its own.
            div()
                .flex_1()
                .flex()
                .flex_col()
                .children(card.map(|card| card.cached(style)))
        };

        // Only under the pointer: there are many cards, and they are mostly looked at.
        let hover_group = SharedString::from(format!("widget-{index}"));
        let header_actions = stored.filter(|_| can_manage).cloned().map(|stored_src| {
            let edit_page = page.clone();
            let remove_page = page.clone();
            let seed = widgets.to_vec();
            let available = available.clone();
            let stored_for_remove = stored_src.clone();
            let mut after_remove = widgets.to_vec();
            if index < after_remove.len() {
                after_remove.remove(index);
            }
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap_0p5()
                .child(
                    IconButton::new(SharedString::from(format!("wedit-{index}")), "pen")
                        .size(px(26.))
                        .tooltip("Edit")
                        .on_click(move |_, window, cx| {
                            let stored_src = stored_src.clone();
                            let seed = seed.clone();
                            let available = available.clone();
                            let _ = edit_page.update(cx, |this, cx| {
                                this.widget_editor.update(cx, |editor, cx| {
                                    editor
                                        .show_edit(stored_src, seed, available, index, window, cx);
                                });
                            });
                        }),
                )
                .child(
                    IconButton::new(SharedString::from(format!("wdel-{index}")), "x")
                        .size(px(26.))
                        .tooltip("Remove")
                        .on_click(move |_, _, cx| {
                            let stored_for_remove = stored_for_remove.clone();
                            let after_remove = after_remove.clone();
                            let _ = remove_page.update(cx, |this, cx| {
                                this.save_widgets(stored_for_remove, after_remove, cx);
                            });
                        }),
                )
        });

        div()
            .min_w_0()
            .col_span(span)
            .relative()
            .group(hover_group.clone())
            // As tall as its neighbor.
            .flex()
            .flex_col()
            .child(card)
            .children(header_actions.map(|actions| {
                div()
                    .absolute()
                    .top_2()
                    .right_2()
                    .invisible()
                    .group_hover(hover_group, |actions| actions.visible())
                    // The chart below it has a menu of its own.
                    .occlude()
                    .child(actions)
            }))
    });

    div()
        .flex_none()
        .grid()
        .grid_cols(columns)
        .gap(CARD_GAP)
        .children(cards)
}

/// Whether a widget says what is up or down, whatever its kind: as a chart, 0 would look like any
/// other value.
fn is_status(widget: &SourceWidget, matched: &[&SourceMetric]) -> bool {
    widget.kind == WidgetKind::Status
        || !matched.is_empty() && matched.iter().all(|it| is_status_metric(&it.name))
}

/// `width` is that of the card.
fn status_widget_card(
    index: usize,
    widget: &SourceWidget,
    reading: &SourceReading,
    matched: &[&SourceMetric],
    width: Pixels,
    clock: ChartClock,
    cx: &App,
) -> Div {
    let scheme = Theme::of(cx);
    let hub = cx.global::<Hub>();
    let mut seconds = 1;
    let statuses = matched
        .iter()
        .zip(metric_names(matched))
        .map(|(metric, label)| {
            let past = measured(reading, metric, hub, clock, cx);
            seconds = past.seconds;
            status(metric.series_key(), label, metric.plot_value(), Some(&past))
        });
    let statuses: Vec<_> = statuses.collect();
    let width = width - PADDING * 2.;
    let style = cx.global::<AppConfig>().sources.status_style;
    let height = natural_height(statuses.len(), width, style);
    let chart = if statuses.is_empty() {
        div()
            .type_style(type_scale::BODY_SMALL)
            .text_color(scheme.on_surface_variant)
            .child("This source does not report it")
    } else {
        let chart = status_chart(statuses, size(width, height), seconds, clock, style);
        let id = format!("status-chart-{index}");
        let menu = ClickMenu::new(id, chart, []).styles(ChartClass::Status, style, |style, cx| {
            AppConfig::update(cx, |app| app.sources.status_style = style);
        });
        div().h(height).child(menu)
    };
    div()
        .debug_selector(|| format!("widget-status-{index}"))
        .p(PADDING)
        .rounded(corner::L)
        .bg(scheme.surface_container_high)
        .flex()
        .flex_col()
        .gap_2()
        .child(
            div()
                .pr(SourceCard::ACTIONS_WIDTH)
                .type_style(type_scale::TITLE_SMALL)
                .text_color(scheme.on_surface)
                .truncate()
                .child(widget.title.clone()),
        )
        .child(chart)
}

fn breakdown_widget_card(
    index: usize,
    widget: &SourceWidget,
    matched: &[&SourceMetric],
    cx: &App,
) -> Div {
    let scheme = Theme::of(cx);
    let part = |metric: &SourceMetric| metric.value.unwrap_or(0.).max(0.);
    let total: f64 = matched.iter().map(|metric| part(metric)).sum();
    let is_known = matched.iter().any(|metric| metric.value.is_some());
    let total_str = amount::known(is_known.then_some(total), widget.unit.as_deref());

    let parts: Vec<(f32, Hsla)> = if total > 0.0 {
        matched
            .iter()
            .enumerate()
            .map(|(slot, m)| {
                let frac = (part(m) / total) as f32;
                (frac, series_color(slot, cx))
            })
            .collect()
    } else {
        vec![(1.0, scheme.surface_container_highest)]
    };

    let labels = metric_names(matched);
    let legend_rows = matched
        .iter()
        .zip(labels)
        .enumerate()
        .map(|(slot, (m, label))| {
            let color = series_color(slot, cx);
            let pct = if total > 0.0 {
                format!(" · {:.0}%", (part(m) / total) * 100.0)
            } else {
                String::new()
            };
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(div().flex_none().size(px(8.)).rounded_full().bg(color))
                        .child(
                            div()
                                .type_style(type_scale::BODY_SMALL)
                                .text_color(scheme.on_surface_variant)
                                .truncate()
                                .child(label),
                        ),
                )
                .child(
                    div()
                        .flex_none()
                        .type_style(type_scale::LABEL_MEDIUM)
                        .tabular_numbers()
                        .text_color(scheme.on_surface)
                        .child(format!(
                            "{}{pct}",
                            amount::known(m.value, widget.unit.as_deref())
                        )),
                )
        });

    div()
        .debug_selector(|| format!("widget-breakdown-{index}"))
        .p_4()
        .rounded(corner::L)
        .bg(scheme.surface_container_high)
        .flex()
        .flex_col()
        .gap_3()
        .child(
            div()
                .pr(px(58.))
                .flex()
                .items_baseline()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .type_style(type_scale::TITLE_SMALL)
                        .text_color(scheme.on_surface_variant)
                        .truncate()
                        .child(widget.title.clone()),
                )
                .child(
                    div()
                        .flex_none()
                        .type_emphasized(type_scale::TITLE_LARGE)
                        .tabular_numbers()
                        .text_color(scheme.on_surface)
                        .child(total_str),
                ),
        )
        .child(StackedBar::new(parts))
        .child(div().flex().flex_col().gap_1p5().children(legend_rows))
}

/// Says why there is nothing to see of a source.
fn notice(title: impl Into<SharedString>, details: impl Into<SharedString>, cx: &App) -> Div {
    let scheme = Theme::of(cx);
    div()
        .flex_none()
        .p_5()
        .rounded(corner::L)
        .bg(scheme.surface_container_high)
        .flex()
        .flex_col()
        .gap_1()
        .child(
            div()
                .type_style(type_scale::TITLE_MEDIUM)
                .text_color(scheme.on_surface)
                .child(title.into()),
        )
        .child(
            div()
                .type_style(type_scale::BODY_SMALL)
                .text_color(scheme.on_surface_variant)
                .child(details.into()),
        )
}

fn source_off_card(
    entry: &SourceEntry,
    can_manage: bool,
    page: WeakEntity<SourcesPage>,
    cx: &App,
) -> Div {
    let title = format!("{} is off", entry.name);
    if !can_manage || entry.stored.is_none() {
        return notice(title, "Nothing is measured while it is off.", cx);
    }
    let id = entry.id.to_owned();
    let details = "Nothing is measured while it is off. Its settings and charts are kept.";
    notice(title, details, cx).child(
        div()
            .flex()
            .pt_2()
            .child(
                Button::new("turn-on-source", "Turn on")
                    .tonal()
                    .on_click(move |_, _, cx| {
                        let _ = page.update(cx, |this, cx| this.set_enabled(id.clone(), true, cx));
                    }),
            ),
    )
}

fn source_down_card(reading: &SourceReading, cx: &App) -> Div {
    let scheme = Theme::of(cx);
    let reason = match &reading.health {
        SourceHealth::Down { reason, .. } => reason.clone(),
        _ => "unreachable".to_owned(),
    };
    div()
        .flex_none()
        .p_5()
        .rounded(corner::L)
        .bg(scheme.error_container)
        .text_color(scheme.on_error_container)
        .flex()
        .flex_col()
        .gap_1()
        .child(
            div()
                .type_style(type_scale::TITLE_MEDIUM)
                .child(format!("{} is unreachable", reading.name)),
        )
        .child(div().type_style(type_scale::BODY_SMALL).child(reason))
}

fn raw_metrics_card(
    reading: &SourceReading,
    stored: Option<&StoredSource>,
    show_sparklines: bool,
    can_manage: bool,
    page: WeakEntity<SourcesPage>,
    cx: &App,
) -> Div {
    let scheme = Theme::of(cx);
    let available = unique_metric_families(reading);
    let seed = effective_widgets(reading, stored);
    let editable = stored.filter(|_| can_manage);

    let rows = list_area()
        .flex()
        .flex_col()
        .children(reading.metrics.iter().enumerate().map(|(index, metric)| {
            let labels = metric.formatted_labels();
            let unit = split_metric_unit(&metric.name).1;
            // The total of a counter too: a rate alone hides what happens rarely.
            let rate = (metric.kind == MetricKind::Counter && metric.rate.is_some())
                .then(|| amount::of_metric(metric, unit));
            let sparkline = (show_sparklines && metric.has_history()).then(|| {
                let id = SharedString::from(format!("raw-spark-{index}"));
                // A sample is about a pixel wide, and there may be hundreds of them.
                let sparkline = sparkline(id, metric, unit, cx).dots(true).still();
                div().flex_none().w(px(80.)).h(px(24.)).child(sparkline)
            });

            let add_btn = editable.cloned().map(|stored_src| {
                let page = page.clone();
                let seed = seed.clone();
                let available = available.clone();
                let family = metric.name.clone();
                IconButton::new(SharedString::from(format!("pin-raw-{index}")), "plus")
                    .size(px(26.))
                    .tooltip("Add to the charts")
                    .on_click(move |_, window, cx| {
                        let stored_src = stored_src.clone();
                        let seed = seed.clone();
                        let available = available.clone();
                        let family = family.clone();
                        let _ = page.update(cx, |this, cx| {
                            this.widget_editor.update(cx, |editor, cx| {
                                editor.show_new(
                                    stored_src,
                                    seed,
                                    available,
                                    Some(family),
                                    window,
                                    cx,
                                );
                            });
                        });
                    })
            });

            list_row(
                div()
                    .debug_selector(|| format!("raw-metric-row-{index}"))
                    .py_1p5()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .type_style(type_scale::BODY_MEDIUM)
                                    .text_color(scheme.on_surface)
                                    .truncate()
                                    .child(metric.name.clone()),
                            )
                            .when(!labels.is_empty(), |col| {
                                col.child(
                                    div()
                                        .type_style(type_scale::BODY_SMALL)
                                        .text_color(scheme.on_surface_variant)
                                        .truncate()
                                        .child(labels),
                                )
                            }),
                    )
                    .children(sparkline)
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .flex_col()
                            .items_end()
                            // So that the lines next to it start at the same place.
                            .min_w(px(72.))
                            .tabular_numbers()
                            .child(
                                div()
                                    .type_emphasized(type_scale::LABEL_LARGE)
                                    .text_color(scheme.on_surface)
                                    .child(amount::known(metric.value, unit)),
                            )
                            .children(rate.map(|rate| {
                                div()
                                    .type_style(type_scale::BODY_SMALL)
                                    .text_color(scheme.on_surface_variant)
                                    .child(rate)
                            })),
                    )
                    .children(add_btn),
                cx,
            )
        }));

    div()
        .flex_none()
        .px_4()
        .py_3()
        .rounded(corner::L)
        .bg(scheme.surface_container_high)
        .flex()
        .flex_col()
        .child(rows)
}

fn broken_files_section(
    broken: &[BrokenSourceFile],
    can_manage: bool,
    page: WeakEntity<SourcesPage>,
    cx: &App,
) -> Div {
    let scheme = Theme::of(cx);
    div()
        .flex()
        .flex_none()
        .flex_col()
        .gap(SEAM)
        .children(broken.iter().enumerate().map(|(index, file)| {
            let filename = file.filename.clone();
            let delete_name = file.filename.clone();
            let page = page.clone();
            div()
                .debug_selector(|| format!("broken-source-{filename}"))
                .px_4()
                .py_3()
                .bg(scheme.error_container)
                .text_color(scheme.on_error_container)
                .connected(index, broken.len(), 1)
                .flex()
                .items_center()
                .justify_between()
                .gap_3()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap_0p5()
                        .child(
                            div()
                                .type_style(type_scale::TITLE_SMALL)
                                .truncate()
                                .child(format!("Broken file: sources.d/{}", file.filename)),
                        )
                        .child(
                            div()
                                .type_style(type_scale::BODY_SMALL)
                                .truncate()
                                .child(file.error.clone()),
                        ),
                )
                .child(
                    div()
                        .flex_none()
                        .debug_selector(|| format!("delete-broken-{}", file.filename))
                        .child(
                            Button::new(
                                SharedString::from(format!("del-broken-{index}")),
                                "Delete file",
                            )
                            .text()
                            .disabled(!can_manage)
                            .on_click(move |_, _, cx| {
                                let _ = page.update(cx, |this, cx| {
                                    this.delete_target(delete_name.clone(), cx);
                                });
                            }),
                        ),
                )
        }))
}

fn empty_state(
    host_name: &str,
    in_past: bool,
    can_manage: bool,
    page: WeakEntity<SourcesPage>,
    cx: &App,
) -> Div {
    let scheme = Theme::of(cx);
    let mut box_div = div()
        .flex_none()
        .p_5()
        .rounded(corner::L)
        .bg(scheme.surface_container_high)
        .flex()
        .flex_col()
        .gap_3()
        .child(
            div()
                .type_style(type_scale::TITLE_MEDIUM)
                .text_color(scheme.on_surface)
                .child(if in_past {
                    "No external sources recorded at this moment".to_owned()
                } else {
                    format!("No external sources on {host_name}")
                }),
        )
        .child(
            div()
                .type_style(type_scale::BODY_SMALL)
                .text_color(scheme.on_surface_variant)
                .child(
                    "Add anything that reports Prometheus metrics over HTTP. Each metric gets a chart by itself.",
                ),
        );

    if !in_past {
        let presets = SOURCE_PRESETS.iter().map(|preset| {
            let page = page.clone();
            let preset_copy = *preset;
            Button::new(
                SharedString::from(format!("empty-preset-{}", preset.id)),
                preset.label,
            )
            .tonal()
            .disabled(!can_manage)
            .on_click(move |_, window, cx| {
                let _ = page.update(cx, |this, cx| {
                    this.editor.update(cx, |editor, cx| {
                        editor.show_new(Some(&preset_copy), window, cx);
                    });
                });
            })
        });
        box_div = box_div.child(div().flex().flex_wrap().gap_2().children(presets));
    }
    box_div
}

fn page_state(snapshot: Option<&ExternalSourcesSnapshot>, has_broken: bool) -> EmblemState {
    let is_down = |source: &SourceReading| matches!(source.health, SourceHealth::Down { .. });
    match snapshot {
        _ if has_broken => EmblemState::Raised,
        None => EmblemState::Unknown,
        Some(snapshot) if snapshot.sources.iter().any(is_down) => EmblemState::Raised,
        Some(_) => EmblemState::Calm,
    }
}

fn summary_line(
    host_name: &str,
    entries: Option<&Vec<SourceEntry>>,
    broken_count: usize,
    in_past: bool,
) -> SharedString {
    let Some(entries) = entries else {
        return "No data".into();
    };
    if entries.is_empty() && broken_count == 0 {
        return format!("{host_name} · No sources").into();
    }
    let on = entries.iter().filter(|entry| entry.enabled);
    let up = on.clone().filter(|entry| {
        let health = entry.reading.map(|reading| &reading.health);
        matches!(health, Some(SourceHealth::Up { .. }))
    });
    let on_count = on.count();
    let mut summary = format!("{host_name} · {} of {on_count} up", up.count());
    let off_count = entries.len() - on_count;
    if off_count > 0 {
        summary += &format!(" · {off_count} off");
    }
    if !in_past && broken_count > 0 {
        summary += &format!(" · {broken_count} broken file(s)");
    }
    summary.into()
}

#[cfg(test)]
mod tests {
    use gpui::{TestAppContext, size};

    use super::*;
    use crate::views::{
        RootView,
        testing::{click, fake_app, fake_sources, fake_sources_down, take_renders},
    };

    #[gpui::test]
    fn renders_empty_state_when_no_sources_configured(cx: &mut TestAppContext) {
        let _app = cx.update(fake_app);
        cx.update(|cx| AppConfig::update(cx, |app| app.layout.show_alone(Page::Sources)));
        let (_root, cx) = cx.add_window_view(RootView::new);
        cx.simulate_resize(size(px(960.), px(900.)));
        cx.run_until_parked();

        assert!(cx.debug_bounds("add-source").is_some());
    }

    #[gpui::test]
    fn every_metric_has_a_chart_without_any_setup(cx: &mut TestAppContext) {
        let (hub, _engine, _wakes) = cx.update(fake_app);
        cx.update(|cx| AppConfig::update(cx, |app| app.layout.show_alone(Page::Sources)));
        let (_root, cx) = cx.add_window_view(RootView::new);
        cx.simulate_resize(size(px(960.), px(900.)));
        cx.run_until_parked();

        cx.update(|_, cx| {
            hub.set_live(false, cx);
            hub.show_one(fake_sources(), cx);
        });
        cx.run_until_parked();

        assert!(cx.debug_bounds("widget-status-0").is_some());
        for chart in ["widget-chart-1", "widget-chart-2", "widget-chart-3"] {
            assert!(cx.debug_bounds(chart).is_some(), "{chart}");
        }

        cx.update(|_, cx| AppConfig::update(cx, |app| app.sources.tab = SourcesTab::Raw));
        cx.run_until_parked();
        assert!(cx.debug_bounds("raw-metric-row-0").is_some());
    }

    #[gpui::test]
    fn charts_stay_while_their_source_is_down(cx: &mut TestAppContext) {
        let (hub, _engine, _wakes) = cx.update(fake_app);
        cx.update(|cx| AppConfig::update(cx, |app| app.layout.show_alone(Page::Sources)));
        let (_root, cx) = cx.add_window_view(RootView::new);
        cx.simulate_resize(size(px(960.), px(900.)));
        cx.update(|_, cx| {
            hub.set_live(false, cx);
            hub.show_one(fake_sources_down(), cx);
        });
        cx.run_until_parked();
        for widget in ["widget-status-0", "widget-chart-1", "widget-chart-3"] {
            assert!(cx.debug_bounds(widget).is_some(), "{widget}");
        }
    }

    #[gpui::test]
    fn a_sliding_chart_redraws_only_itself(cx: &mut TestAppContext) {
        let (hub, _engine, _wakes) = cx.update(fake_app);
        cx.update(|cx| AppConfig::update(cx, |app| app.layout.show_alone(Page::Sources)));
        let (root, cx) = cx.add_window_view(RootView::new);
        cx.simulate_resize(size(px(960.), px(900.)));
        cx.update(|_, cx| {
            hub.set_live(false, cx);
            hub.show_one(fake_sources(), cx);
        });
        cx.run_until_parked();

        let page = root.read_with(cx, |root, cx| root.workspace.read(cx).view(Page::Sources));
        let page = page.unwrap().downcast::<SourcesPage>().unwrap();
        let card = page.read_with(cx, |page, _| {
            assert_eq!(page.cards.len(), 3);
            page.cards[0].clone()
        });
        take_renders();
        // What an animation frame does.
        card.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        assert_eq!(take_renders(), [("SourceCard", 1)].into());
    }

    fn setup_with_source_store(
        cx: &mut TestAppContext,
        snapshot: ExternalSourcesSnapshot,
    ) -> (
        std::sync::Arc<monitor_sources::SourceStore>,
        tempfile::TempDir,
        tempfile::TempDir,
        Hub,
        crate::backend::EventReceiver,
    ) {
        use monitor_history::{Limits, Recorder};

        use crate::{backend::LocalBackend, hub::testing::Fixed, servers::ServerManager};

        let _ = cx.update(fake_app);
        let history_dir = tempfile::tempdir().unwrap();
        let sources_dir = tempfile::tempdir().unwrap();
        let store =
            monitor_sources::SourceStore::open(sources_dir.path().to_path_buf(), false, false);
        let recorder = Recorder::open(history_dir.path().into(), Limits::default());
        let mut builder = LocalBackend::builder(recorder).with_sources(store.clone());
        builder.register(Fixed(snapshot));
        let (backend, events) = builder.build();
        let hub = cx.update(|cx| {
            let hub = Hub::new(backend.clone(), cx);
            cx.set_global(hub.clone());
            TimeMachine::init(cx);
            ServerManager::init_for_test(hub.clone(), cx);
            AppConfig::update(cx, |app| {
                app.appearance.reduced_motion = true;
                app.layout.show_alone(Page::Sources);
            });
            hub
        });
        (store, sources_dir, history_dir, hub, events)
    }

    #[gpui::test]
    fn deletes_broken_source_file_without_touching_valid_sources(cx: &mut TestAppContext) {
        use std::fs;

        use monitor_core::SourceSpec;

        let (store, sources_dir, _history_dir, _hub, _events) =
            setup_with_source_store(cx, ExternalSourcesSnapshot::default());
        store
            .upsert(
                None,
                SourceSpec {
                    id: "postgres".into(),
                    name: "Postgres".into(),
                    preset: Some("postgres".into()),
                    url: "http://127.0.0.1:9187/metrics".into(),
                    interval_secs: 5,
                    enabled: true,
                    include: vec!["pg_".into()],
                    max_series: 100,
                    widgets: Vec::new(),
                },
            )
            .unwrap();
        fs::write(sources_dir.path().join("bad.toml"), "name = [invalid").unwrap();

        let (_root, cx) = cx.add_window_view(|_, cx| SourcesPage::new(cx));
        cx.simulate_resize(size(px(960.), px(900.)));
        cx.run_until_parked();

        assert!(cx.debug_bounds("broken-source-bad.toml").is_some());
        assert!(cx.debug_bounds("delete-broken-bad.toml").is_some());

        click("delete-broken-bad.toml", cx);
        cx.run_until_parked();

        assert!(!sources_dir.path().join("bad.toml").exists());
        assert!(sources_dir.path().join("postgres.toml").is_file());
        assert!(cx.debug_bounds("broken-source-bad.toml").is_none());
    }

    #[gpui::test]
    fn editor_modal_saves_preset_source_with_private_permissions(cx: &mut TestAppContext) {
        use std::{fs, os::unix::fs::PermissionsExt};

        let (_store, sources_dir, _history_dir, _hub, _events) =
            setup_with_source_store(cx, ExternalSourcesSnapshot::default());

        let (_root, cx) = cx.add_window_view(|_, cx| SourcesPage::new(cx));
        cx.simulate_resize(size(px(960.), px(900.)));
        cx.run_until_parked();

        click("add-source", cx);
        cx.run_until_parked();
        click("preset-postgres", cx);
        cx.run_until_parked();
        click("save-source", cx);
        cx.run_until_parked();

        let path = sources_dir.path().join("postgresql.toml");
        assert!(path.is_file(), "expected {} to be created", path.display());
        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    #[gpui::test]
    fn widget_editor_adds_and_persists_custom_widget_to_sources_d(cx: &mut TestAppContext) {
        use std::fs;

        use monitor_core::SourceSpec;

        let (store, sources_dir, _history_dir, hub, events) =
            setup_with_source_store(cx, fake_sources());
        store
            .upsert(
                None,
                SourceSpec {
                    id: "api".into(),
                    name: "API".into(),
                    preset: Some("custom".into()),
                    url: "http://127.0.0.1:9090/metrics".into(),
                    interval_secs: 5,
                    enabled: true,
                    include: vec![],
                    max_series: 100,
                    widgets: Vec::new(),
                },
            )
            .unwrap();

        let (_root, cx) = cx.add_window_view(|_, cx| SourcesPage::new(cx));
        cx.simulate_resize(size(px(960.), px(900.)));
        cx.update(|_, cx| hub.deliver_next(&events, cx));
        cx.run_until_parked();

        click("add-widget", cx);
        cx.run_until_parked();
        click("widget-metric-http_requests_in_flight", cx);
        cx.run_until_parked();
        click("save-widget", cx);
        cx.run_until_parked();

        let saved_toml = fs::read_to_string(sources_dir.path().join("api.toml")).unwrap();
        assert!(saved_toml.contains("[[widgets]]"), "{saved_toml}");
        assert!(
            saved_toml.contains("http_requests_in_flight"),
            "{saved_toml}"
        );
    }
    #[gpui::test]
    fn a_source_is_turned_off_and_on_from_the_list(cx: &mut TestAppContext) {
        let (store, _sources_dir, _history_dir, hub, events) =
            setup_with_source_store(cx, fake_sources());
        store
            .upsert(
                None,
                monitor_core::SourceSpec {
                    id: "api".into(),
                    name: "API".into(),
                    preset: None,
                    url: "http://127.0.0.1:9090/metrics".into(),
                    interval_secs: 5,
                    enabled: true,
                    include: vec![],
                    max_series: 100,
                    widgets: Vec::new(),
                },
            )
            .unwrap();
        let (_root, cx) = cx.add_window_view(|_, cx| SourcesPage::new(cx));
        cx.simulate_resize(size(px(960.), px(900.)));
        cx.update(|_, cx| hub.deliver_next(&events, cx));
        cx.run_until_parked();
        assert!(cx.debug_bounds("widget-chart-1").is_some());

        // Twice, as the second time needs the hash of what the first one saved.
        for is_on in [false, true, false] {
            click("switch-source-api", cx);
            assert_eq!(store.list().sources[0].spec.enabled, is_on);
            assert_eq!(cx.debug_bounds("widget-chart-1").is_some(), is_on);
            // It never disappears along with its switch.
            assert!(cx.debug_bounds("switch-source-api").is_some());
        }
    }

    #[gpui::test]
    fn a_source_cannot_be_turned_off_in_the_past(cx: &mut TestAppContext) {
        let (hub, _engine, _wakes) = cx.update(fake_app);
        cx.update(|cx| AppConfig::update(cx, |app| app.layout.show_alone(Page::Sources)));
        let (_root, cx) = cx.add_window_view(RootView::new);
        cx.simulate_resize(size(px(960.), px(900.)));
        cx.update(|_, cx| {
            hub.set_live(false, cx);
            hub.show_one(fake_sources(), cx);
        });
        cx.run_until_parked();

        click("switch-source-api", cx);
        assert!(cx.debug_bounds("widget-chart-1").is_some());
        assert!(cx.debug_bounds("add-widget").is_none());
    }
}
