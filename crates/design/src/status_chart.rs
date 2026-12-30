use std::{rc::Rc, sync::Arc};

use gpui::{
    App, Bounds, Div, ElementId, Hsla, IntoElement, MouseMoveEvent, Pixels, RenderOnce,
    SharedString, Size, Window, canvas, div, fill, point, prelude::*, px, size,
};
use gpui_m3::{
    ShapeName, Theme, corner,
    theme::{
        alpha,
        type_scale::{self, TypeScaleExt},
    },
};

use crate::{
    Emblem, EmblemState,
    readout::{Hover, Reading, Readout},
    sparkline::clear,
};

/// Whether something works.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Health {
    Up,
    Down,
    /// Nobody could tell, which is neither good nor bad.
    Unknown,
}

impl Health {
    /// The worst first.
    fn rank(self) -> u8 {
        match self {
            Self::Down => 0,
            Self::Unknown => 1,
            Self::Up => 2,
        }
    }
}

/// One thing of a [`StatusChart`].
#[derive(Clone)]
pub struct Status {
    /// Tells it from the others of its chart.
    pub id: SharedString,
    pub label: SharedString,
    /// Where it is, or empty if that is clear. It is what is cut off first.
    pub place: SharedString,
    pub health: Health,
    /// The state in words, so that it is not told by color alone.
    pub detail: SharedString,
    /// Whether it worked, the latest last. `None` where nobody could tell.
    pub samples: Arc<[Option<bool>]>,
}

/// Shows what works and what does not. A line that goes from 1 to 0 would look like one of many
/// values, but being down is bad: here it turns red, its shape gets spikes, and so does its past.
///
/// If there is no room for all, those that are down come first.
#[derive(IntoElement)]
pub struct StatusChart {
    statuses: Vec<Status>,
    size: Size<Pixels>,
    capacity: usize,
    span: SharedString,
    is_dense: bool,
    readout: Option<Readouts>,
}

/// What a [`StatusChart`] says under the pointer.
#[derive(Clone)]
struct Readouts {
    /// When something was so many samples ago.
    time: Rc<dyn Fn(usize) -> SharedString>,
    /// How long so many samples are.
    length: Rc<dyn Fn(usize) -> SharedString>,
}

/// How a [`StatusChart`] shares its space.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Arrangement {
    columns: usize,
    tile: Size<Pixels>,
    gap: Pixels,
    /// How many there is room for.
    shown: usize,
    is_compact: bool,
}

impl StatusChart {
    const GAP: Pixels = px(8.);
    const HEADER_HEIGHT: Pixels = px(20.);
    const MIN_COLUMN_WIDTH: Pixels = px(168.);
    /// With its history.
    const TILE_HEIGHT: Pixels = px(78.);
    const MAX_TILE_HEIGHT: Pixels = px(148.);
    /// In one line, without it.
    const COMPACT_HEIGHT: Pixels = px(36.);
    const MAX_COMPACT_HEIGHT: Pixels = px(44.);
    const COMPACT_GAP: Pixels = px(6.);
    const MIN_COMPACT_WIDTH: Pixels = px(140.);
    /// In less, its name needs all of a compact tile. Its color and shape still tell its state.
    const MIN_WIDTH_WITH_DETAIL: Pixels = px(190.);
    /// More than these are compact if the chart may choose its height.
    const MAX_LARGE: usize = 12;
    /// Of a dense chart.
    const ROW_HEIGHT: Pixels = px(20.);
    const MAX_ROW_HEIGHT: Pixels = px(32.);

    /// `size` is what it has, or [`StatusChart::natural_height`]. `capacity` is the most samples that
    /// there can be, and `span` how long ago the first of them was.
    pub fn new(
        statuses: impl IntoIterator<Item = Status>,
        size: Size<Pixels>,
        capacity: usize,
        span: impl Into<SharedString>,
    ) -> Self {
        Self {
            statuses: statuses.into_iter().collect(),
            size,
            capacity,
            span: span.into(),
            is_dense: false,
            readout: None,
        }
    }

    /// A thin row for each, which is mostly its past.
    pub fn dense(mut self, is_dense: bool) -> Self {
        self.is_dense = is_dense;
        self
    }

    /// Says under the pointer what the state was, and for how long. `time` gets how many samples ago
    /// that was, and `length` how many samples it lasted.
    pub fn readout(
        mut self,
        time: impl Fn(usize) -> SharedString + 'static,
        length: impl Fn(usize) -> SharedString + 'static,
    ) -> Self {
        self.readout = Some(Readouts {
            time: Rc::new(time),
            length: Rc::new(length),
        });
        self
    }

    /// Like [`StatusChart::natural_height`], if it is dense.
    pub fn dense_height(count: usize) -> Pixels {
        Self::HEADER_HEIGHT + Self::GAP + Self::ROW_HEIGHT * count.max(1) as f32
    }

    /// How many rows there is room for, and how tall they are.
    fn rows(count: usize, height: Pixels) -> (usize, Pixels) {
        let height = height - Self::HEADER_HEIGHT - Self::GAP;
        let fitting = ((height + px(0.01)) / Self::ROW_HEIGHT) as usize;
        let shown = fitting.clamp(1, count.max(1));
        let row = (height / shown as f32).clamp(Self::ROW_HEIGHT, Self::MAX_ROW_HEIGHT);
        (shown, row)
    }

    fn row(&self, status: &Status, height: Pixels, window: &mut Window, cx: &mut App) -> Div {
        let scheme = *Theme::of(cx);
        let is_down = status.health == Health::Down;
        let color = if is_down {
            scheme.error
        } else {
            scheme.on_surface
        };
        let name = match status.place.is_empty() {
            true => status.label.clone(),
            false => format!("{} · {}", status.label, status.place).into(),
        };
        div()
            .debug_selector(|| {
                let state = format!("{:?}", status.health).to_lowercase();
                format!("status-{state}-{}", status.label)
            })
            .h(height)
            .flex()
            .items_center()
            .gap_2()
            .type_style(type_scale::BODY_SMALL)
            .text_color(color)
            .child(div().flex_none().w_1_3().truncate().child(name))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h(height * 0.7)
                    .child(self.strip(status, window, cx)),
            )
    }

    /// What it needs to show all of them.
    pub fn natural_height(count: usize, width: Pixels) -> Pixels {
        let columns = Self::columns(count, width, Self::MIN_COLUMN_WIDTH, Self::GAP);
        let rows = count.div_ceil(columns).max(1);
        let tile = if count > Self::MAX_LARGE {
            Self::COMPACT_HEIGHT
        } else {
            Self::TILE_HEIGHT
        };
        Self::HEADER_HEIGHT + (tile + Self::GAP) * rows as f32
    }

    fn columns(count: usize, width: Pixels, least: Pixels, gap: Pixels) -> usize {
        let fitting = (width + gap) / (least + gap);
        (fitting as usize).clamp(1, count.max(1))
    }

    fn arrange(count: usize, area: Size<Pixels>) -> Arrangement {
        let height = area.height - Self::HEADER_HEIGHT - Self::GAP;
        let fitting = |least: Size<Pixels>, gap: Pixels| {
            let columns = Self::columns(count, area.width, least.width, gap);
            let rows = ((height + gap) / (least.height + gap)) as usize;
            (columns, rows.max(1))
        };
        let large = size(Self::MIN_COLUMN_WIDTH, Self::TILE_HEIGHT);
        let compact = size(Self::MIN_COMPACT_WIDTH, Self::COMPACT_HEIGHT);
        let (most, rows) = fitting(large, Self::GAP);
        let is_compact = most * rows < count;
        let (most, rows, gap, least, highest) = if is_compact {
            let (most, rows) = fitting(compact, Self::COMPACT_GAP);
            let highest = Self::MAX_COMPACT_HEIGHT;
            (most, rows, Self::COMPACT_GAP, compact.height, highest)
        } else {
            (most, rows, Self::GAP, large.height, Self::MAX_TILE_HEIGHT)
        };
        // As wide as they can be: names are long.
        let columns = count.div_ceil(rows).clamp(1, most);
        let used = count.div_ceil(columns).clamp(1, rows);
        let gaps = |count: usize| gap * (count - 1) as f32;
        Arrangement {
            columns,
            tile: size(
                (area.width - gaps(columns)) / columns as f32,
                ((height - gaps(used)) / used as f32).clamp(least, highest),
            ),
            gap,
            shown: count.min(rows * columns),
            is_compact,
        }
    }

    /// What there is to say about all of them, and whether it is bad.
    fn summary(statuses: &[Status]) -> (String, Health) {
        let count = |health| statuses.iter().filter(|it| it.health == health).count();
        let (down, unknown, all) = (count(Health::Down), count(Health::Unknown), statuses.len());
        if down > 0 && all == 1 {
            ("Down".into(), Health::Down)
        } else if down > 0 {
            (format!("{down} of {all} down"), Health::Down)
        } else if unknown == all {
            ("Not known now".into(), Health::Unknown)
        } else if unknown > 0 {
            (format!("{unknown} of {all} not known"), Health::Unknown)
        } else if all == 1 {
            ("Up".into(), Health::Up)
        } else {
            (format!("All {all} up"), Health::Up)
        }
    }

    fn header(&self, left_out: &[Status], cx: &App) -> Div {
        let scheme = Theme::of(cx);
        let (summary, health) = Self::summary(&self.statuses);
        let more = (!left_out.is_empty()).then(|| {
            let is_fine = left_out.iter().all(|it| it.health == Health::Up);
            let state = if is_fine { " up" } else { "" };
            format!("+{} more{state}", left_out.len())
        });
        div()
            .flex_none()
            .h(Self::HEADER_HEIGHT)
            .flex()
            .items_center()
            .gap_2()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .type_emphasized(type_scale::TITLE_SMALL)
                    .text_color(match health {
                        Health::Down => scheme.error,
                        Health::Up => scheme.primary,
                        Health::Unknown => scheme.on_surface_variant,
                    })
                    .child(summary),
            )
            .child(
                div()
                    .flex_none()
                    .type_style(type_scale::LABEL_SMALL)
                    .text_color(scheme.on_surface_variant)
                    .child(more.map_or_else(|| self.span.clone(), SharedString::from)),
            )
    }

    fn tile(&self, status: &Status, layout: Arrangement, window: &mut Window, cx: &mut App) -> Div {
        let scheme = *Theme::of(cx);
        let is_down = status.health == Health::Down;
        let (background, text, quiet) = if is_down {
            let text = scheme.on_error_container;
            (scheme.error_container, text, text)
        } else {
            (
                scheme.surface_container_highest,
                scheme.on_surface,
                scheme.on_surface_variant,
            )
        };
        let strip_height = px(12.);
        let padding = if layout.is_compact { px(6.) } else { px(10.) };
        let emblem_size = if layout.is_compact {
            px(24.)
        } else {
            let room = layout.tile.height - padding * 2. - strip_height - px(6.);
            room.min(layout.tile.width * 0.3).min(px(72.)).max(px(36.))
        };
        let (icon, state) = match status.health {
            Health::Up => ("check", EmblemState::Calm),
            Health::Down => ("alert", EmblemState::Critical),
            Health::Unknown => ("more", EmblemState::Unknown),
        };
        let id = ElementId::from(status.id.clone());
        let emblem = Emblem::new(id, icon, shape(&status.id))
            .size(emblem_size)
            .measured(state);
        // On this background, the one of its state would not stand out.
        let emblem = match status.health {
            Health::Up => emblem.colors(scheme.primary, scheme.on_primary),
            Health::Unknown => emblem.colors(scheme.outline_variant, scheme.on_surface_variant),
            Health::Down => emblem,
        };
        let label = div()
            .truncate()
            .type_style(if emblem_size >= px(56.) {
                type_scale::TITLE_LARGE
            } else {
                type_scale::TITLE_SMALL
            })
            .text_color(text)
            .child(status.label.clone());
        let detail = div()
            .truncate()
            .type_style(type_scale::BODY_SMALL)
            .text_color(quiet)
            .child(match status.place.is_empty() || layout.is_compact {
                true => status.detail.clone(),
                false => format!("{} · {}", status.detail, status.place).into(),
            });
        let tile = div()
            .debug_selector(|| {
                let state = format!("{:?}", status.health).to_lowercase();
                format!("status-{state}-{}", status.label)
            })
            .min_w_0()
            .h(layout.tile.height)
            .p(padding)
            .rounded(corner::M)
            .overflow_hidden()
            .bg(background);
        if layout.is_compact {
            let has_room = layout.tile.width >= Self::MIN_WIDTH_WITH_DETAIL;
            let has_detail = has_room && status.health != Health::Up;
            return tile
                .flex()
                .items_center()
                .gap_2()
                .child(div().flex_none().child(emblem))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .child(label.flex_none().max_w_full())
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .type_style(type_scale::BODY_SMALL)
                                .text_color(quiet)
                                .child(status.place.clone()),
                        ),
                )
                .when(has_detail, |tile| {
                    tile.child(
                        div()
                            .flex_none()
                            .max_w(layout.tile.width / 2.)
                            .child(detail),
                    )
                });
        }
        tile.flex()
            .flex_col()
            .gap(px(6.))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .items_center()
                    .gap_2p5()
                    .child(div().flex_none().child(emblem))
                    .child(div().flex_1().min_w_0().child(label).child(detail)),
            )
            .child(
                div()
                    .flex_none()
                    .h(strip_height)
                    .child(self.strip(status, window, cx)),
            )
    }

    /// Its past: a thin band while it worked, and a tall red bar for each time that it did not.
    fn strip(
        &self,
        status: &Status,
        window: &mut Window,
        cx: &mut App,
    ) -> impl IntoElement + use<> {
        let scheme = *Theme::of(cx);
        let stretches: Rc<[Stretch]> = stretches(&status.samples, self.capacity).into();
        let id = Arc::new(ElementId::from(status.id.clone()));
        let hover = self.readout.is_some().then(|| {
            let id = ElementId::NamedChild(id.clone(), "hover".into());
            window.use_keyed_state(id, cx, |_, _| Hover::default())
        });
        let slots = self.capacity.max(1);
        let index_at = move |hover: &Hover| {
            let x = (hover.pointer?.x - hover.plot.left()) / hover.plot.size.width;
            Some(((x * slots as f32).max(0.) as usize).min(slots - 1))
        };
        let unknown = if status.health == Health::Down {
            alpha(scheme.on_error_container, 0.25)
        } else {
            scheme.outline_variant
        };
        let is_dense = self.is_dense;
        let look = move |worked: Option<bool>| -> (Hsla, f32) {
            match worked {
                Some(true) => (scheme.primary, if is_dense { 0.7 } else { 0.4 }),
                Some(false) => (scheme.error, 1.),
                None => (unknown, 0.16),
            }
        };
        let capacity = slots as f32;
        let spot = hover.as_ref().and_then(|hover| {
            let hover = hover.read(cx);
            Some((index_at(hover)?, hover.plot))
        });
        let readout = spot.zip(self.readout.clone());
        let readout = readout.and_then(|((index, plot), readouts)| {
            let stretch = *stretches.iter().find(|it| index < it.end)?;
            let length = (readouts.length)(stretch.end - stretch.start);
            let (name, color) = match stretch.worked {
                Some(true) => ("Up", scheme.primary),
                Some(false) => ("Down", scheme.error),
                None => ("Not known", scheme.outline),
            };
            let x = plot.left() + plot.size.width * ((index as f32 + 0.5) / capacity);
            Some(Readout {
                at: point(x, plot.bottom() + px(8.)),
                chart: plot,
                time: (readouts.time)(slots - 1 - index),
                readings: vec![Reading {
                    color,
                    name: name.into(),
                    value: format!("for {length}").into(),
                    height: 0.,
                }],
            })
        });
        let spot = spot.map(|(index, _)| index);
        let spot_color = alpha(scheme.on_surface, 0.5);
        let painted = hover.clone();
        let strip = canvas(
            |_, _, _| {},
            move |bounds, (), window, cx| {
                if let Some(hover) = &painted {
                    hover.update(cx, |hover, _| hover.plot = bounds);
                }
                let step = bounds.size.width / capacity;
                // Those that are down last, over the others: one sample may be less than a pixel.
                let (down, others): (Vec<&Stretch>, Vec<&Stretch>) = stretches
                    .iter()
                    .partition(|stretch| stretch.worked == Some(false));
                for stretch in others.into_iter().chain(down) {
                    let (color, height) = look(stretch.worked);
                    let height = bounds.size.height * height;
                    let width = step * (stretch.end - stretch.start) as f32 - px(1.);
                    let width = width.max(px(3.));
                    let left = bounds.left() + step * stretch.start as f32;
                    let left = left.min(bounds.right() - width);
                    let top = bounds.center().y - height / 2.;
                    let bar = Bounds::new(point(left, top), size(width, height));
                    let radius = (height.min(width) / 2.).min(px(6.));
                    window.paint_quad(fill(bar, color).corner_radii(radius));
                }
                if let Some(index) = spot {
                    let left = bounds.left() + step * (index as f32 + 0.5);
                    let line =
                        Bounds::new(point(left, bounds.top()), size(px(1.), bounds.size.height));
                    window.paint_quad(fill(line, spot_color));
                }
            },
        )
        .size_full();
        let area = div()
            .id(ElementId::NamedChild(id, "strip".into()))
            .size_full()
            .child(strip)
            .children(readout);
        let Some(hover) = hover else { return area };
        let (moved, left) = (hover.clone(), hover);
        area.on_mouse_move(move |event: &MouseMoveEvent, _, cx| {
            moved.update(cx, |hover, cx| {
                let before = index_at(hover);
                hover.pointer = Some(event.position);
                if before != index_at(hover) {
                    cx.notify();
                }
            });
        })
        .on_hover(move |is_over, _, cx| {
            if !is_over {
                clear(&left, cx);
            }
        })
    }
}

/// Always the same for the same thing, so that it can be recognized.
fn shape(id: &str) -> ShapeName {
    const SHAPES: [ShapeName; 6] = [
        ShapeName::Cookie7,
        ShapeName::Clover4,
        ShapeName::Flower,
        ShapeName::Cookie4,
        ShapeName::Puffy,
        ShapeName::Clover8,
    ];
    SHAPES[id.bytes().map(usize::from).sum::<usize>() % SHAPES.len()]
}

/// Samples in a row that say the same.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Stretch {
    worked: Option<bool>,
    start: usize,
    end: usize,
}

/// The latest sample is at the end of `capacity`, and nothing is known of what is before the first.
fn stretches(samples: &[Option<bool>], capacity: usize) -> Vec<Stretch> {
    let samples = &samples[samples.len().saturating_sub(capacity)..];
    let missing = capacity - samples.len();
    let all = std::iter::repeat_n(None, missing).chain(samples.iter().copied());
    let mut stretches: Vec<Stretch> = Vec::new();
    for (index, worked) in all.enumerate() {
        match stretches.last_mut() {
            Some(last) if last.worked == worked => last.end = index + 1,
            _ => stretches.push(Stretch {
                worked,
                start: index,
                end: index + 1,
            }),
        }
    }
    stretches
}

impl RenderOnce for StatusChart {
    fn render(mut self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let layout = Self::arrange(self.statuses.len(), self.size);
        let (rows, row_height) = Self::rows(self.statuses.len(), self.size.height);
        let shown = if self.is_dense { rows } else { layout.shown };
        if shown < self.statuses.len() {
            // Otherwise they keep their places, to be found again.
            self.statuses.sort_by_key(|status| status.health.rank());
        }
        let (shown, left_out) = self.statuses.split_at(shown);
        let header = self.header(left_out, cx);
        let mut statuses = Vec::new();
        for status in shown {
            statuses.push(if self.is_dense {
                self.row(status, row_height, window, cx)
            } else {
                self.tile(status, layout, window, cx)
            });
        }
        let body = if self.is_dense {
            div().flex().flex_col()
        } else {
            div()
                .grid()
                .grid_cols(layout.columns as u16)
                .gap(layout.gap)
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap(Self::GAP)
            .child(header)
            .child(body.children(statuses))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn statuses(healths: &[Health]) -> Vec<Status> {
        let status = |&health| Status {
            id: "".into(),
            label: "".into(),
            place: "".into(),
            health,
            detail: "".into(),
            samples: [].into(),
        };
        healths.iter().map(status).collect()
    }

    #[test]
    fn one_that_is_down_is_what_the_summary_says() {
        use Health::*;
        for (healths, summary, health) in [
            (&[Up, Up][..], "All 2 up", Up),
            (&[Up], "Up", Up),
            (&[Down], "Down", Down),
            (&[Up, Down, Unknown], "1 of 3 down", Down),
            (&[Up, Unknown], "1 of 2 not known", Unknown),
            (&[Unknown, Unknown], "Not known now", Unknown),
        ] {
            let expected = (summary.to_owned(), health);
            assert_eq!(StatusChart::summary(&statuses(healths)), expected);
        }
    }

    #[test]
    fn tiles_never_need_more_room_than_there_is() {
        for count in 1..=40 {
            for (width, height) in [(180., 150.), (300., 160.), (620., 300.), (1200., 900.)] {
                let area = size(px(width), px(height));
                let layout = StatusChart::arrange(count, area);
                assert!(layout.shown >= 1 && layout.shown <= count);
                let rows = layout.shown.div_ceil(layout.columns) as f32;
                let tiles = layout.tile.height * rows + layout.gap * (rows - 1.);
                let used = StatusChart::HEADER_HEIGHT + StatusChart::GAP + tiles;
                assert!(
                    used <= area.height + px(0.01),
                    "{count} in {area:?}: {layout:?}"
                );
            }
            for width in [180., 620., 1200.] {
                let height = StatusChart::natural_height(count, px(width));
                let layout = StatusChart::arrange(count, size(px(width), height));
                assert_eq!(layout.shown, count, "at its natural height");
            }
        }
    }

    #[test]
    fn dense_rows_fit() {
        for count in 1..=40 {
            let height = StatusChart::dense_height(count);
            assert_eq!(StatusChart::rows(count, height).0, count);
            for height in [60., 148., 900.] {
                let (shown, row) = StatusChart::rows(count, px(height));
                let used = StatusChart::HEADER_HEIGHT + StatusChart::GAP + row * shown as f32;
                assert!(used <= px(height + 0.1), "{count} in {height}");
            }
        }
    }

    #[test]
    fn a_small_block_still_shows_four() {
        let layout = StatusChart::arrange(4, size(px(306.), px(148.)));
        assert_eq!((layout.shown, layout.columns), (4, 2));
    }

    #[test]
    fn a_single_one_gets_all_the_width() {
        let layout = StatusChart::arrange(1, size(px(600.), px(200.)));
        assert_eq!((layout.columns, layout.tile.width), (1, px(600.)));
        assert!(!layout.is_compact);
    }

    #[test]
    fn the_past_ends_at_the_right() {
        let stretch = |worked, start, end| Stretch { worked, start, end };
        let samples = [Some(true), Some(true), Some(false), None, Some(true)];
        assert_eq!(
            stretches(&samples, 7),
            [
                stretch(None, 0, 2),
                stretch(Some(true), 2, 4),
                stretch(Some(false), 4, 5),
                stretch(None, 5, 6),
                stretch(Some(true), 6, 7),
            ]
        );
        assert_eq!(
            stretches(&samples, 1),
            [stretch(Some(true), 0, 1)],
            "only the latest fit"
        );
    }
}
