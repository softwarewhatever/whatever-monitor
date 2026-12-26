use gpui::{Pixels, Styled, px};
use gpui_m3::corner;

/// Lays out tiles as one piece cut into several: the group has round corners, and the cuts inside
/// it almost none.
pub trait Connected: Styled + Sized {
    /// For the tile at `index` of `count`, in a grid with `columns`. The last tile must fill what is
    /// left of its row, so give it [`last_span`] columns.
    fn connected(self, index: usize, count: usize, columns: usize) -> Self {
        let [top_left, top_right, bottom_right, bottom_left] = outer_corners(index, count, columns)
            .map(|is_outer| if is_outer { corner::L } else { corner::XS });
        self.rounded_tl(top_left)
            .rounded_tr(top_right)
            .rounded_br(bottom_right)
            .rounded_bl(bottom_left)
    }
}

impl<E: Styled> Connected for E {}

/// Between the tiles.
pub const SEAM: Pixels = px(2.);

/// How many columns the last of `count` tiles takes to fill its row.
pub fn last_span(count: usize, columns: usize) -> usize {
    match count % columns {
        0 => 1,
        used => columns - used + 1,
    }
}

/// Clockwise from the top left.
fn outer_corners(index: usize, count: usize, columns: usize) -> [bool; 4] {
    let last = count.saturating_sub(1);
    let last_row = last / columns;
    [
        index == 0,
        index == last.min(columns - 1),
        index == last,
        index == last_row * columns,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The tile that has each corner of the group.
    fn corners(count: usize, columns: usize) -> [Vec<usize>; 4] {
        std::array::from_fn(|corner| {
            (0..count)
                .filter(|index| outer_corners(*index, count, columns)[corner])
                .collect()
        })
    }

    #[test]
    fn the_group_has_four_round_corners() {
        assert_eq!(corners(8, 4), [[0], [3], [7], [4]]);
        assert_eq!(corners(5, 4), [[0], [3], [4], [4]]);
        assert_eq!(corners(2, 4), [[0], [1], [1], [0]]);
        assert_eq!(corners(3, 1), [[0], [0], [2], [2]]);
        assert_eq!(corners(1, 1), [[0], [0], [0], [0]]);
    }

    #[test]
    fn the_last_tile_fills_its_row() {
        assert_eq!(last_span(8, 4), 1);
        assert_eq!(last_span(5, 4), 4);
        assert_eq!(last_span(3, 4), 2);
        assert_eq!(last_span(3, 1), 1);
    }
}
