use std::{collections::HashMap, rc::Rc, time::Instant};

use gpui::{
    AnyElement, App, Bounds, CursorStyle, DispatchPhase, ElementId, Entity, FocusHandle,
    IntoElement, KeyDownEvent, MouseButton, MouseMoveEvent, MouseUpEvent, Pixels, Point,
    RenderOnce, ScrollHandle, SharedString, Size, Window, canvas, container_query, div, point,
    prelude::*, px, size,
};
use gpui_m3::{
    Icon, Spring, Theme, corner,
    motion::{animate_from, key, request_animation_frame},
    theme::{
        Elevation, alpha,
        type_scale::{self, TypeScaleExt},
    },
};

use crate::assets::{GRIP, RESIZE};

/// How many columns and rows a [`Tile`] takes, at least one of each.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TileSpan {
    pub columns: usize,
    pub rows: usize,
}

/// One piece of a [`TileBoard`], like a small window: a title to drag it by, and what it shows.
pub struct Tile {
    key: u32,
    span: TileSpan,
    title: SharedString,
    action: Option<AnyElement>,
    content: AnyElement,
}

impl Tile {
    /// `key` tells it from the others, wherever it is. `content` must fill the space it is given.
    pub fn new(
        key: u32,
        span: TileSpan,
        title: impl Into<SharedString>,
        content: impl IntoElement,
    ) -> Self {
        Self {
            key,
            span,
            title: title.into(),
            action: None,
            content: content.into_any_element(),
        }
    }

    /// A button at the end of the title.
    pub fn action(mut self, action: impl IntoElement) -> Self {
        self.action = Some(action.into_any_element());
        self
    }
}

type OnMove = Rc<dyn Fn(u32, usize, &mut App)>;
type OnResize = Rc<dyn Fn(u32, TileSpan, &mut App)>;

/// Tiles in columns, which can be dragged to another place by their title and resized by their
/// corner. Meanwhile the others already make room. Escape puts everything back.
///
/// The order of the tiles decides where they are: each one goes to the first place where it fits. So
/// there are no overlaps, and the same tiles work for any number of columns. The board does not keep
/// the order or the sizes. Apply what it reports and render it again.
///
/// It fills the space its parent gives it, and scrolls if the tiles need more.
#[derive(IntoElement)]
pub struct TileBoard {
    id: ElementId,
    columns: usize,
    tiles: Vec<Tile>,
    on_move: Option<OnMove>,
    on_resize: Option<OnResize>,
}

impl TileBoard {
    pub const MAX_ROW_SPAN: usize = 4;
    const GAP: Pixels = px(12.);
    /// Fits the labels of a chart and a readable line. In a narrower board there are fewer columns.
    const MIN_COLUMN_WIDTH: Pixels = px(200.);
    const MIN_ROW_HEIGHT: Pixels = px(216.);
    /// Few rows do not take all the space, so that there is some to make a tile taller.
    const MAX_ROW_HEIGHT: Pixels = px(340.);
    const TITLE_HEIGHT: Pixels = px(36.);
    const PADDING: Pixels = px(8.);
    const HANDLE: Pixels = px(24.);
    /// How far the pointer goes before a press is a drag.
    const THRESHOLD: f32 = 4.;
    /// So close to the top or the bottom, dragging scrolls.
    const SCROLL_ZONE: Pixels = px(48.);
    /// In pixels per second, right at the edge.
    const SCROLL_SPEED: f32 = 900.;

    /// There are fewer `columns` while so many do not fit.
    pub fn new(
        id: impl Into<ElementId>,
        columns: usize,
        tiles: impl IntoIterator<Item = Tile>,
    ) -> Self {
        Self {
            id: id.into(),
            columns: columns.max(1),
            tiles: tiles.into_iter().collect(),
            on_move: None,
            on_resize: None,
        }
    }

    /// Runs when the tile with a key was dropped where it has another index in the order.
    pub fn on_move(mut self, on_move: impl Fn(u32, usize, &mut App) + 'static) -> Self {
        self.on_move = Some(Rc::new(on_move));
        self
    }

    /// Runs when the tile with a key was given another size.
    pub fn on_resize(mut self, on_resize: impl Fn(u32, TileSpan, &mut App) + 'static) -> Self {
        self.on_resize = Some(Rc::new(on_resize));
        self
    }
}

/// Where a tile is, in columns and rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Slot {
    column: usize,
    row: usize,
    span: TileSpan,
}

/// Puts each tile, in this order, in the first place where it fits. None may be wider than `columns`.
fn pack(spans: impl IntoIterator<Item = TileSpan>, columns: usize) -> Vec<Slot> {
    // Whether each cell is taken, row by row.
    let mut taken: Vec<Vec<bool>> = Vec::new();
    let mut place = |span: TileSpan| {
        let is_free = |taken: &Vec<Vec<bool>>, column: usize, row: usize| {
            taken
                .iter()
                .skip(row)
                .take(span.rows)
                .all(|cells| !cells[column..column + span.columns].contains(&true))
        };
        let (row, column) = (0..)
            .flat_map(|row| (0..=columns - span.columns).map(move |column| (row, column)))
            .find(|&(row, column)| is_free(&taken, column, row))
            .expect("there is always room under the last row");
        if taken.len() < row + span.rows {
            taken.resize(row + span.rows, vec![false; columns]);
        }
        for cells in &mut taken[row..row + span.rows] {
            cells[column..column + span.columns].fill(true);
        }
        Slot { column, row, span }
    };
    spans.into_iter().map(&mut place).collect()
}

fn row_count(slots: &[Slot]) -> usize {
    let ends = slots.iter().map(|slot| slot.row + slot.span.rows);
    ends.max().unwrap_or(0)
}

/// The size of the columns and rows.
#[derive(Debug, Clone, Copy)]
struct Cells {
    columns: usize,
    size: Size<Pixels>,
}

impl Cells {
    fn length(cell: Pixels, count: usize) -> Pixels {
        cell * count as f32 + TileBoard::GAP * count.saturating_sub(1) as f32
    }

    /// The number of cells that comes closest to a length, at least one.
    fn count(cell: Pixels, length: Pixels) -> usize {
        ((length + TileBoard::GAP) / (cell + TileBoard::GAP))
            .round()
            .max(1.) as usize
    }

    /// How many columns there is room for, at least one.
    fn count_fitting(width: Pixels) -> usize {
        let step = TileBoard::MIN_COLUMN_WIDTH + TileBoard::GAP;
        (((width + TileBoard::GAP) / step) as usize).max(1)
    }

    fn bounds(&self, slot: Slot) -> Bounds<Pixels> {
        let step = self.size + size(TileBoard::GAP, TileBoard::GAP);
        Bounds::new(
            point(
                step.width * slot.column as f32,
                step.height * slot.row as f32,
            ),
            size(
                Self::length(self.size.width, slot.span.columns),
                Self::length(self.size.height, slot.span.rows),
            ),
        )
    }

    /// The index for the tile at `from` that brings its center closest to `center`. It does not
    /// depend on where the tiles are while it is dragged, so they never flicker between two places.
    fn closest_index(&self, spans: &[TileSpan], from: usize, center: Point<Pixels>) -> usize {
        let distance = |to: usize| {
            let slots = pack(moved(spans, from, to), self.columns);
            let offset = self.bounds(slots[to]).center() - center;
            offset.magnitude()
        };
        (0..spans.len())
            .map(|to| (to, distance(to)))
            // Of two that are as good, the one that moves the others the least.
            .min_by(|(a, near), (b, far)| {
                near.total_cmp(far)
                    .then(a.abs_diff(from).cmp(&b.abs_diff(from)))
            })
            .map_or(from, |(to, _)| to)
    }
}

/// The items with the one at `from` at the index `to` instead.
fn moved<T: Copy>(items: &[T], from: usize, to: usize) -> Vec<T> {
    let mut items = items.to_vec();
    let item = items.remove(from);
    items.insert(to, item);
    items
}

struct State {
    gesture: Option<Gesture>,
    scroll: ScrollHandle,
    /// Where each tile was last drawn, on the board.
    drawn: HashMap<u32, Bounds<Pixels>>,
    focus: FocusHandle,
}

#[derive(Debug, Clone, Copy)]
struct Gesture {
    key: u32,
    kind: Kind,
    /// Where the button went down, on the board.
    start: Point<Pixels>,
    pointer: Point<Pixels>,
    /// Whether the pointer has moved enough to mean it.
    has_started: bool,
    /// Kept until the end: if the rows changed meanwhile, everything would move under the pointer.
    row_height: Pixels,
    /// When it last scrolled the board.
    scrolled: Option<Instant>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Move,
    Resize,
}

/// What a gesture would do if it ended now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Change {
    Move { to: usize },
    Resize { span: TileSpan },
}

/// What a gesture needs to know about the board.
#[derive(Clone)]
struct Plan {
    cells: Cells,
    keys: Vec<u32>,
    /// None is wider than the board.
    spans: Vec<TileSpan>,
    /// The same, but as wide as they would be on a board with more columns.
    wanted: Vec<TileSpan>,
}

impl Plan {
    /// Also returns the index of its tile, and where on the board the tile is held.
    fn follow(&self, gesture: &Gesture, state: &State) -> Option<(usize, Bounds<Pixels>, Change)> {
        let index = self.keys.iter().position(|key| *key == gesture.key)?;
        let slot = pack(self.spans.iter().copied(), self.cells.columns)[index];
        let rest = self.cells.bounds(slot);
        // The board may have scrolled since, so the distance on the screen is not enough.
        let origin = state.scroll.bounds().origin + state.scroll.offset();
        let distance = gesture.pointer - origin - gesture.start;
        Some(match gesture.kind {
            Kind::Move => {
                let held = Bounds::new(rest.origin + distance, rest.size);
                let to = self.cells.closest_index(&self.spans, index, held.center());
                (index, held, Change::Move { to })
            }
            Kind::Resize => {
                let wanted = rest.size + size(distance.x, distance.y);
                // To the right there is only so much.
                let most = self.cells.columns - slot.column;
                let span = TileSpan {
                    columns: Cells::count(self.cells.size.width, wanted.width).min(most),
                    rows: Cells::count(self.cells.size.height, wanted.height)
                        .min(TileBoard::MAX_ROW_SPAN),
                };
                let held = size(
                    wanted.width.clamp(
                        self.cells.size.width,
                        Cells::length(self.cells.size.width, most),
                    ),
                    wanted.height.clamp(
                        self.cells.size.height,
                        Cells::length(self.cells.size.height, TileBoard::MAX_ROW_SPAN),
                    ),
                );
                (
                    index,
                    Bounds::new(rest.origin, held),
                    Change::Resize { span },
                )
            }
        })
    }

    /// Where each tile is once `change` is made to the one at `index`.
    fn slots(&self, change: Option<(usize, Change)>) -> Vec<Slot> {
        let columns = self.cells.columns;
        match change {
            None => pack(self.spans.iter().copied(), columns),
            Some((index, Change::Resize { span })) => {
                let mut spans = self.spans.clone();
                spans[index] = span;
                pack(spans, columns)
            }
            Some((from, Change::Move { to })) => {
                let slots = pack(moved(&self.spans, from, to), columns);
                // Back to the order of the tiles.
                moved(&slots, to, from)
            }
        }
    }
}

impl TileBoard {
    /// Starts to follow the pointer.
    fn press(
        state: &Entity<State>,
        key: u32,
        kind: Kind,
        row_height: Pixels,
        pointer: Point<Pixels>,
        window: &mut Window,
        cx: &mut App,
    ) {
        state.update(cx, |state, cx| {
            let origin = state.scroll.bounds().origin + state.scroll.offset();
            state.gesture = Some(Gesture {
                key,
                kind,
                start: pointer - origin,
                pointer,
                has_started: false,
                row_height,
                scrolled: None,
            });
            // For the Escape key.
            state.focus.focus(window, cx);
            cx.notify();
        });
    }

    fn drag(state: &Entity<State>, event: &MouseMoveEvent, cx: &mut App) {
        state.update(cx, |state, cx| {
            let origin = state.scroll.bounds().origin + state.scroll.offset();
            let Some(gesture) = &mut state.gesture else {
                return;
            };
            gesture.pointer = event.position;
            let distance = event.position - origin - gesture.start;
            gesture.has_started |= distance.magnitude() >= f64::from(Self::THRESHOLD);
            cx.notify();
        });
    }

    /// Scrolls while a tile is held near the top or the bottom.
    fn scroll(state: &Entity<State>, height: Pixels, window: &mut Window, cx: &mut App) {
        state.update(cx, |state, _| {
            let Some(gesture) = state.gesture.as_mut().filter(|it| it.has_started) else {
                return;
            };
            let view = state.scroll.bounds();
            let above = (view.top() + Self::SCROLL_ZONE - gesture.pointer.y) / Self::SCROLL_ZONE;
            let below = (gesture.pointer.y - view.bottom() + Self::SCROLL_ZONE) / Self::SCROLL_ZONE;
            let speed = below.clamp(0., 1.) - above.clamp(0., 1.);
            let offset = state.scroll.offset();
            let most = (height - view.size.height).max(px(0.));
            let can_scroll = if speed > 0. {
                offset.y > -most
            } else {
                speed < 0. && offset.y < px(0.)
            };
            if !can_scroll {
                gesture.scrolled = None;
                return;
            }
            let now = Instant::now();
            let elapsed = gesture.scrolled.replace(now).map_or(0., |last| {
                // After a frame that took long, it does not jump.
                now.duration_since(last).as_secs_f32().min(0.05)
            });
            let y = offset.y - px(speed * Self::SCROLL_SPEED * elapsed);
            state
                .scroll
                .set_offset(point(offset.x, y.clamp(-most, px(0.))));
            request_animation_frame(window);
        });
    }

    fn content(
        self,
        available: Size<Pixels>,
        window: &mut Window,
        cx: &mut App,
    ) -> impl IntoElement + use<> {
        let state = window.use_keyed_state(key(&self.id, "state"), cx, |_, cx| State {
            gesture: None,
            scroll: ScrollHandle::new(),
            drawn: HashMap::new(),
            focus: cx.focus_handle(),
        });

        let fitting = Cells::count_fitting(available.width);
        let columns = self.columns.min(fitting);
        let spans: Vec<_> = self
            .tiles
            .iter()
            .map(|tile| TileSpan {
                columns: tile.span.columns.clamp(1, columns),
                rows: tile.span.rows.clamp(1, Self::MAX_ROW_SPAN),
            })
            .collect();
        let gesture = state.read(cx).gesture;
        let row_height = gesture.map_or_else(
            || {
                Self::row_height(
                    row_count(&pack(spans.iter().copied(), columns)),
                    available.height,
                )
            },
            |gesture| gesture.row_height,
        );
        let gaps = Self::GAP * (columns - 1) as f32;
        let plan = Plan {
            cells: Cells {
                columns,
                size: size((available.width - gaps) / columns as f32, row_height),
            },
            keys: self.tiles.iter().map(|tile| tile.key).collect(),
            spans,
            wanted: self.tiles.iter().map(|tile| tile.span).collect(),
        };

        let rows_at_rest = row_count(&plan.slots(None));
        let is_active = gesture.is_some_and(|gesture| gesture.has_started);
        // While something is held, there is always an empty row to put it in.
        let height = Cells::length(row_height, rows_at_rest + usize::from(is_active));
        Self::scroll(&state, height, window, cx);
        let held = gesture
            .filter(|gesture| gesture.has_started)
            .and_then(|gesture| plan.follow(&gesture, state.read(cx)));
        let slots = plan.slots(held.map(|(index, _, change)| (index, change)));
        let height = height.max(Cells::length(row_height, row_count(&slots)));
        self.reveal_new(&state, &plan, &slots, cx);

        let scheme = *Theme::of(cx);
        let target = held.map(|(index, ..)| {
            let bounds = plan.cells.bounds(slots[index]);
            place(div(), bounds)
                .debug_selector(|| "tile-target".into())
                .rounded(corner::L)
                .border_2()
                .border_color(alpha(scheme.primary, 0.6))
                .bg(alpha(scheme.primary, 0.12))
        });

        let held_index = held.map(|(index, ..)| index);
        let mut drawn = HashMap::new();
        let mut elements = Vec::new();
        let mut lifted = None;
        for (index, tile) in self.tiles.into_iter().enumerate() {
            let tile_key = tile.key;
            let bounds = match held {
                Some((held, bounds, _)) if held == index => bounds,
                _ => {
                    let target = plan.cells.bounds(slots[index]);
                    let last = state.read(cx).drawn.get(&tile_key).copied();
                    // It continues from there, also after it was dropped.
                    let from = to_array(last.unwrap_or(target));
                    from_array(animate_from(
                        ("tile-place", tile_key as usize),
                        Spring::SPATIAL,
                        from,
                        to_array(target),
                        window,
                        cx,
                    ))
                }
            };
            drawn.insert(tile_key, bounds);
            let is_held = held_index == Some(index);
            let element = frame(tile, bounds, is_held, row_height, &state, cx);
            if is_held {
                lifted = Some(element);
            } else {
                elements.push(element);
            }
        }
        state.update(cx, |state, _| state.drawn = drawn);

        let escape = state.clone();
        let (scroll, focus) = {
            let state = state.read(cx);
            (state.scroll.clone(), state.focus.clone())
        };
        div()
            .size_full()
            .track_focus(&focus)
            .on_key_down(move |event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    escape.update(cx, |state, cx| {
                        state.gesture = None;
                        cx.notify();
                    });
                }
            })
            .child(
                div()
                    .id(self.id)
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&scroll)
                    .child(
                        div()
                            .relative()
                            .w_full()
                            .h(height)
                            .children(target)
                            .children(elements)
                            // On top of the others.
                            .children(lifted),
                    ),
            )
            .child(pointer_listener(
                state,
                plan,
                held.and(gesture).map(|gesture| gesture.kind),
                self.on_move,
                self.on_resize,
            ))
    }

    fn row_height(rows: usize, available: Pixels) -> Pixels {
        let rows = rows.max(1) as f32;
        let height = (available - Self::GAP * (rows - 1.)) / rows;
        height.clamp(Self::MIN_ROW_HEIGHT, Self::MAX_ROW_HEIGHT)
    }

    /// Scrolls to a tile that was just added.
    fn reveal_new(&self, state: &Entity<State>, plan: &Plan, slots: &[Slot], cx: &mut App) {
        let state = state.read(cx);
        let is_new = |tile: &Tile| !state.drawn.contains_key(&tile.key);
        // Not when all of them are.
        let Some(index) = self
            .tiles
            .iter()
            .position(is_new)
            .filter(|_| !state.drawn.is_empty())
        else {
            return;
        };
        let tile = plan.cells.bounds(slots[index]);
        let (offset, view) = (state.scroll.offset(), state.scroll.bounds().size.height);
        let y = offset.y.min(view - tile.bottom()).max(-tile.top());
        state.scroll.set_offset(point(offset.x, y));
    }
}

impl RenderOnce for TileBoard {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        container_query(move |size, window, cx| self.content(size, window, cx))
    }
}

fn to_array(bounds: Bounds<Pixels>) -> [f32; 4] {
    [
        bounds.origin.x,
        bounds.origin.y,
        bounds.size.width,
        bounds.size.height,
    ]
    .map(f32::from)
}

fn from_array(values: [f32; 4]) -> Bounds<Pixels> {
    let [x, y, width, height] = values.map(px);
    Bounds::new(point(x, y), size(width, height))
}

fn place<E: Styled>(element: E, bounds: Bounds<Pixels>) -> E {
    element
        .absolute()
        .left(bounds.origin.x)
        .top(bounds.origin.y)
        .w(bounds.size.width)
        .h(bounds.size.height)
}

/// Draws a tile with its title and its corner.
fn frame(
    tile: Tile,
    bounds: Bounds<Pixels>,
    is_held: bool,
    row_height: Pixels,
    state: &Entity<State>,
    cx: &App,
) -> AnyElement {
    let scheme = Theme::of(cx);
    let tile_key = tile.key;
    let press = |kind| {
        let state = state.clone();
        move |event: &gpui::MouseDownEvent, window: &mut Window, cx: &mut App| {
            TileBoard::press(
                &state,
                tile_key,
                kind,
                row_height,
                event.position,
                window,
                cx,
            );
        }
    };
    let title = div()
        .flex_none()
        .flex()
        .items_center()
        .h(TileBoard::TITLE_HEIGHT)
        .pr_1()
        .child(
            div()
                .debug_selector(|| format!("tile-title-{tile_key}"))
                .flex_1()
                .min_w_0()
                .h_full()
                .flex()
                .items_center()
                .gap_1()
                .cursor_grab()
                .on_mouse_down(MouseButton::Left, press(Kind::Move))
                .child(
                    Icon::new(GRIP)
                        .size(px(18.))
                        .color(scheme.on_surface_variant),
                )
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .type_style(type_scale::TITLE_SMALL)
                        .text_color(scheme.on_surface)
                        .child(tile.title),
                ),
        )
        .children(tile.action);
    let handle = div()
        .debug_selector(|| format!("tile-corner-{tile_key}"))
        .absolute()
        .right_0()
        .bottom_0()
        .size(TileBoard::HANDLE)
        .flex()
        .items_center()
        .justify_center()
        // Not a click on the content under it.
        .occlude()
        .cursor_nwse_resize()
        .on_mouse_down(MouseButton::Left, press(Kind::Resize))
        .child(
            Icon::new(RESIZE)
                .size(px(16.))
                .color(scheme.on_surface_variant),
        );
    place(div(), bounds)
        .id(("tile", tile_key as usize))
        .debug_selector(|| format!("tile-{tile_key}"))
        .flex()
        .flex_col()
        .px(TileBoard::PADDING)
        .pb(TileBoard::PADDING)
        .rounded(corner::L)
        .bg(scheme.surface_container_high)
        .when(is_held, |tile| {
            tile.bg(scheme.surface_container_highest)
                .shadow(Elevation::Level4.shadow(scheme))
        })
        .child(title)
        .child(div().flex_1().min_h_0().child(tile.content))
        .child(handle)
        .into_any_element()
}

/// Follows the pointer wherever it goes, also outside of the board.
fn pointer_listener(
    state: Entity<State>,
    plan: Plan,
    active: Option<Kind>,
    on_move: Option<OnMove>,
    on_resize: Option<OnResize>,
) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |_, (), window, _| {
            if let Some(kind) = active {
                window.set_window_cursor_style(match kind {
                    Kind::Move => CursorStyle::ClosedHand,
                    Kind::Resize => CursorStyle::ResizeUpLeftDownRight,
                });
            }
            let finish = move |state: &Entity<State>, cx: &mut App| {
                let done = state.update(cx, |state, cx| {
                    let gesture = state.gesture.take()?;
                    cx.notify();
                    let followed = plan.follow(&gesture, state)?;
                    gesture.has_started.then_some((gesture.key, followed))
                });
                let Some((key, (index, _, change))) = done else {
                    return;
                };
                match change {
                    Change::Move { to } if to != index => {
                        if let Some(on_move) = &on_move {
                            on_move(key, to, cx);
                        }
                    }
                    Change::Resize { span } if span != plan.spans[index] => {
                        if let Some(on_resize) = &on_resize {
                            // Only its height changed, so with more room it is as wide as before.
                            let is_as_wide = span.columns == plan.spans[index].columns;
                            let columns = if is_as_wide {
                                plan.wanted[index].columns
                            } else {
                                span.columns
                            };
                            on_resize(key, TileSpan { columns, ..span }, cx);
                        }
                    }
                    _ => {}
                }
            };
            let finish = Rc::new(finish);
            let (moving, move_finish) = (state.clone(), finish.clone());
            window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                if phase != DispatchPhase::Capture || moving.read(cx).gesture.is_none() {
                    return;
                }
                if event.pressed_button == Some(MouseButton::Left) {
                    TileBoard::drag(&moving, event, cx);
                } else {
                    // The button went up where the window could not see it.
                    move_finish(&moving, cx);
                }
            });
            window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                if phase == DispatchPhase::Capture
                    && event.button == MouseButton::Left
                    && state.read(cx).gesture.is_some()
                {
                    finish(&state, cx);
                }
            });
        },
    )
    .absolute()
    .size_0()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn span(columns: usize, rows: usize) -> TileSpan {
        TileSpan { columns, rows }
    }

    /// The column and the row of each tile.
    fn places(spans: &[TileSpan], columns: usize) -> Vec<(usize, usize)> {
        let slots = pack(spans.iter().copied(), columns);
        slots.iter().map(|slot| (slot.column, slot.row)).collect()
    }

    #[test]
    fn each_tile_goes_to_the_first_place_where_it_fits() {
        let one = span(1, 1);
        assert_eq!(places(&[one; 3], 2), [(0, 0), (1, 0), (0, 1)]);
        assert_eq!(places(&[one; 3], 1), [(0, 0), (0, 1), (0, 2)]);
        // The last one fills the hole that the wide one left.
        let spans = [one, span(2, 1), one];
        assert_eq!(places(&spans, 2), [(0, 0), (0, 1), (1, 0)]);
        let spans = [span(1, 2), one, one, span(2, 1)];
        assert_eq!(places(&spans, 2), [(0, 0), (1, 0), (1, 1), (0, 2)]);
        assert_eq!(row_count(&pack(spans, 2)), 3);
        assert_eq!(row_count(&[]), 0);
    }

    #[test]
    fn tiles_never_overlap() {
        // Every size, in an order that leaves holes.
        let spans: Vec<_> = (0..40)
            .map(|index| span(1 + index * 7 % 4, 1 + index * 5 % 3))
            .collect();
        let slots = pack(spans, 4);
        let mut cells = std::collections::HashSet::new();
        for slot in slots {
            assert!(slot.column + slot.span.columns <= 4);
            for row in slot.row..slot.row + slot.span.rows {
                for column in slot.column..slot.column + slot.span.columns {
                    assert!(cells.insert((column, row)), "{slot:?}");
                }
            }
        }
    }

    fn cells() -> Cells {
        Cells {
            columns: 2,
            size: size(px(200.), px(200.)),
        }
    }

    #[test]
    fn a_tile_goes_where_its_center_is() {
        let cells = cells();
        let spans = [span(1, 1); 4];
        for (to, slot) in pack(spans, 2).into_iter().enumerate() {
            let near = cells.bounds(slot).center() + point(px(30.), px(-30.));
            for from in 0..4 {
                assert_eq!(cells.closest_index(&spans, from, near), to);
            }
        }
        let far_below = point(px(500.), px(5000.));
        assert_eq!(cells.closest_index(&spans, 0, far_below), 3);
    }

    #[test]
    fn a_change_leaves_the_tiles_in_their_own_order() {
        let plan = Plan {
            cells: cells(),
            keys: vec![7, 8, 9],
            spans: vec![span(1, 1), span(2, 1), span(1, 1)],
            wanted: vec![span(1, 1), span(2, 1), span(1, 1)],
        };
        let places = |change| {
            let slots = plan.slots(change);
            let places = slots.iter().map(|slot| (slot.column, slot.row));
            places.collect::<Vec<_>>()
        };
        assert_eq!(places(None), [(0, 0), (0, 1), (1, 0)]);
        // The wide one first.
        let change = Some((1, Change::Move { to: 0 }));
        assert_eq!(places(change), [(0, 1), (0, 0), (1, 1)]);
        let change = Some((1, Change::Resize { span: span(1, 1) }));
        assert_eq!(places(change), [(0, 0), (1, 0), (0, 1)]);
    }

    #[test]
    fn lengths_round_to_the_closest_number_of_cells() {
        let cell = px(200.);
        for count in 1..5 {
            let length = Cells::length(cell, count);
            assert_eq!(Cells::count(cell, length), count);
            assert_eq!(Cells::count(cell, length + px(90.)), count);
            assert_eq!(Cells::count(cell, length + px(120.)), count + 1);
        }
        assert_eq!(Cells::count(cell, px(-300.)), 1);
        assert_eq!(Cells::count_fitting(px(270.)), 1);
        assert_eq!(Cells::count_fitting(px(412.)), 2);
    }
}
