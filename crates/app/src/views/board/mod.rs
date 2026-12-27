//! The page that starts blank: the user fills its blocks with whatever they want to see, of any
//! machine, and drags and resizes them. It is the one place for all machines, so it does not depend on
//! which one is selected.

mod chart;
mod picker;
mod sources;

#[cfg(test)]
mod tests;

use gpui::{
    Context, Div, Entity, IntoElement, Pixels, Render, SharedString, Size, StyleRefinement,
    Subscription, Window, div, prelude::*,
};
use monitor_design::{
    Button, EmblemState, IconButton, Segment, SegmentedButtons, Theme, Tile, TileBoard, TileSpan,
    TypeScaleExt, type_scale,
};

use self::{chart::BlockChart, picker::ReadingPicker};
use super::page::{Heading, adaptive, toggle, toggles};
use crate::{
    backend::ConnectionState,
    board::{Block, Board},
    config::{AppConfig, ServersConfig},
    format,
    layout::Page,
    servers::ServerManager,
};

const _: () = assert!(Board::MAX_ROWS == TileBoard::MAX_ROW_SPAN);

/// Lays out the blocks of the config's [`Board`]. Their charts animate on their own schedules, so each
/// is a cached view. Only those of the blocks exist, so removing one ends its subscriptions.
pub struct BoardPage {
    board: Board,
    /// Their names are in the titles.
    servers: ServersConfig,
    /// By the IDs of their blocks.
    charts: Vec<(u32, Entity<BlockChart>)>,
    picker: Entity<ReadingPicker>,
    _config: Subscription,
    _servers: Subscription,
}

impl BoardPage {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let manager = ServerManager::global(cx);
        let mut this = Self {
            servers: cx.global::<AppConfig>().servers.clone(),
            _servers: cx.observe(&manager, |_, _, cx| cx.notify()),
            board: cx.global::<AppConfig>().board.clone(),
            charts: Vec::new(),
            picker: cx.new(ReadingPicker::new),
            _config: cx.observe_global::<AppConfig>(|this, cx| {
                let AppConfig { board, servers, .. } = cx.global::<AppConfig>();
                let (board, servers) = (board.clone(), servers.clone());
                if this.servers != servers {
                    this.servers = servers;
                    cx.notify();
                }
                if this.board != board {
                    this.board = board;
                    this.follow_blocks(cx);
                    cx.notify();
                }
            }),
        };
        this.follow_blocks(cx);
        this
    }

    /// Keeps the charts of the blocks that are still there, wherever they are now.
    fn follow_blocks(&mut self, cx: &mut Context<Self>) {
        self.charts
            .retain(|(id, _)| self.board.block(*id).is_some());
        for block in self.board.blocks() {
            let id = block.id();
            if self.charts.iter().all(|(other, _)| *other != id) {
                let picker = self.picker.clone();
                self.charts
                    .push((id, cx.new(|cx| BlockChart::new(id, picker, cx))));
            }
        }
    }

    /// The names of the machines on the board of which nothing arrives.
    fn unreachable(&self, cx: &Context<Self>) -> Vec<String> {
        let manager = ServerManager::global(cx).read(cx);
        let servers = self.servers.remote.iter();
        let is_unreachable = |id: &str| {
            self.board.uses(id)
                && manager.connection_state(id, cx) != Some(ConnectionState::Connected)
        };
        servers
            .filter(|server| is_unreachable(&server.id))
            .map(|server| server.name.clone())
            .collect()
    }

    fn tile(&self, block: &Block) -> Option<Tile> {
        let id = block.id();
        let (_, chart) = self.charts.iter().find(|(other, _)| *other == id)?;
        let span = TileSpan {
            columns: block.columns(),
            rows: block.rows(),
        };
        let chart = chart.clone().cached(StyleRefinement::default().size_full());
        let remove = div()
            .flex_none()
            .debug_selector(|| format!("remove-block-{id}"))
            .child(
                IconButton::new("remove", "x")
                    .size(gpui::px(28.))
                    .tooltip("Remove")
                    .on_click(move |_, _, cx| {
                        AppConfig::update(cx, |app| app.board.remove(id));
                    }),
            );
        Some(Tile::new(id, span, sources::title(block, &self.servers), chart).action(remove))
    }

    fn content(&mut self, size: Size<Pixels>, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let count = self.board.blocks().len();
        let picker = self.picker.clone();
        let blocks = format::count(count as u32, "block", "blocks");
        let unreachable = self.unreachable(cx);
        let state = if unreachable.is_empty() {
            EmblemState::Calm
        } else {
            EmblemState::Raised
        };
        let details: [SharedString; 2] = [
            if unreachable.is_empty() {
                blocks
            } else {
                format!("{blocks} · No connection to {}", unreachable.join(", ")).into()
            },
            "Drag a block by its title, or its corner to resize it".into(),
        ];
        div()
            .debug_selector(|| "board-page".into())
            .size_full()
            .flex()
            .flex_col()
            .gap_4()
            .capture_any_mouse_down(move |_, _, cx| {
                picker.update(cx, |picker, _| picker.note_press());
            })
            .child(
                Heading {
                    page: Page::Expressiveness,
                    state,
                    details: details.into(),
                    value: None,
                }
                .element(size.width, cx),
            )
            .child(self.controls(cx))
            .child(div().flex_1().min_h_0().map(|area| {
                if count == 0 {
                    area.child(nothing(cx))
                } else {
                    let tiles = self.board.blocks().iter().filter_map(|it| self.tile(it));
                    area.child(
                        TileBoard::new("tiles", self.board.columns(), tiles)
                            .on_move(|id, index, cx| {
                                AppConfig::update(cx, |app| app.board.move_to(id, index));
                            })
                            .on_resize(|id, span, cx| {
                                AppConfig::update(cx, |app| {
                                    app.board.resize(id, span.columns, span.rows);
                                });
                            }),
                    )
                }
            }))
            .child(self.picker.clone())
    }

    fn controls(&self, cx: &Context<Self>) -> Div {
        let columns = div()
            .debug_selector(|| "board-columns".into())
            .flex()
            .items_center()
            .gap_2()
            .child(
                div()
                    .type_style(type_scale::LABEL_LARGE)
                    .text_color(Theme::of(cx).on_surface_variant)
                    .child("Columns"),
            )
            .child(
                SegmentedButtons::new(
                    "columns",
                    (1..=Board::MAX_COLUMNS).map(|count| Segment::label(count.to_string())),
                    self.board.columns() - 1,
                )
                .on_change(|index, _, cx| {
                    AppConfig::update(cx, |app| app.board.set_columns(index + 1));
                }),
            );
        let add = div().debug_selector(|| "add-block".into()).child(
            Button::new("add-block", "Add block")
                .icon("plus")
                .tonal()
                .on_click(|_, _, cx| AppConfig::update(cx, |app| app.board.add())),
        );
        toggles([
            columns,
            toggle("Grid", self.board.grid, |app, on| app.board.grid = on),
            toggle("Dots", self.board.dots, |app, on| app.board.dots = on),
            add,
        ])
        .items_center()
    }
}

/// What a board without blocks shows.
fn nothing(cx: &Context<BoardPage>) -> Div {
    div()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .type_style(type_scale::BODY_LARGE)
        .text_color(Theme::of(cx).on_surface_variant)
        .child("Add a block to start")
}

impl Render for BoardPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        adaptive(cx, Self::content)
    }
}
