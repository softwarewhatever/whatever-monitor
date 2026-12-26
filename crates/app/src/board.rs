//! What the user put on the board: the page that starts blank and shows whatever they choose.

use monitor_core::{DiskMetric, GpuMetric, MemoryMetric, Metric};
use serde::{Deserialize, Deserializer, Serialize, de::DeserializeOwned};

/// Something that was measured over time, which a block can show as a line.
///
/// Devices are saved by what tells them apart, since adding or removing one may move the others. One
/// may not be there now, or at a past moment. Its line is then empty and never that of another one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "of", rename_all = "kebab-case")]
pub enum Reading {
    /// The usage of the whole CPU.
    Cpu,
    Core {
        id: u32,
    },
    Memory {
        metric: MemoryMetric,
    },
    Gpu {
        /// Its address on the PCI bus.
        card: String,
        metric: GpuMetric,
    },
    Disk {
        /// Its name.
        disk: String,
        metric: DiskMetric,
    },
    CpuTemperature,
    GpuTemperature {
        card: String,
    },
    DiskTemperature {
        disk: String,
    },
}

/// The axes of a chart. Only readings with the same one can share a chart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scale {
    Percent,
    Celsius,
    /// Of disks, which are measured less often, so the same width is more time.
    DiskCelsius,
}

impl Reading {
    pub fn scale(&self) -> Scale {
        match self {
            Self::Cpu
            | Self::Core { .. }
            | Self::Memory { .. }
            | Self::Gpu { .. }
            | Self::Disk { .. } => Scale::Percent,
            Self::CpuTemperature | Self::GpuTemperature { .. } => Scale::Celsius,
            Self::DiskTemperature { .. } => Scale::DiskCelsius,
        }
    }

    /// The color it gets if no other line of the block has it, so that it is mostly the same in all
    /// of them. The main reading of each kind has one of its own.
    fn favorite_color(&self) -> usize {
        fn index<M: Metric>(metric: M) -> usize {
            let index = M::ALL.iter().position(|other| *other == metric);
            index.expect("`Metric::ALL` has every metric")
        }
        let color = match self {
            Self::Cpu | Self::CpuTemperature => 0,
            Self::Core { id } => *id as usize,
            Self::Memory { metric } => 1 + index(*metric),
            Self::Gpu { metric, .. } => 2 + index(*metric),
            Self::GpuTemperature { .. } => 2,
            Self::Disk { metric, .. } => 3 + index(*metric),
            Self::DiskTemperature { .. } => 3,
        };
        color % Block::MAX_LINES
    }
}

/// A line of a block.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Line {
    pub reading: Reading,
    /// Which series color it has. Kept, so that it does not change when other lines come and go.
    pub color: usize,
}

/// A chart that shows what the user chose, or nothing yet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Block {
    id: u32,
    columns: usize,
    rows: usize,
    #[serde(deserialize_with = "valid_items")]
    lines: Vec<Line>,
}

impl Block {
    /// As many as there are colors to tell them apart.
    pub const MAX_LINES: usize = 8;

    fn empty(id: u32) -> Self {
        Self {
            id,
            columns: 1,
            rows: 1,
            lines: Vec::new(),
        }
    }

    /// Different for each block of the board.
    pub fn id(&self) -> u32 {
        self.id
    }

    /// How many columns it takes. The board may have fewer.
    pub fn columns(&self) -> usize {
        self.columns
    }

    pub fn rows(&self) -> usize {
        self.rows
    }

    /// All of them have the same scale.
    pub fn lines(&self) -> &[Line] {
        &self.lines
    }

    /// `None` while it is empty.
    pub fn scale(&self) -> Option<Scale> {
        Some(self.lines.first()?.reading.scale())
    }

    pub fn shows(&self, reading: &Reading) -> bool {
        self.lines.iter().any(|line| line.reading == *reading)
    }

    /// Whether `reading` would need a color that there is not.
    pub fn is_full_for(&self, reading: &Reading) -> bool {
        self.lines.len() >= Self::MAX_LINES
            && !self.shows(reading)
            && self.scale() == Some(reading.scale())
    }

    /// Adds or removes it. Those of another scale make way for it.
    fn toggle(&mut self, reading: Reading) {
        if self.shows(&reading) {
            self.lines.retain(|line| line.reading != reading);
            return;
        }
        if self.is_full_for(&reading) {
            return;
        }
        let scale = reading.scale();
        self.lines.retain(|line| line.reading.scale() == scale);
        let favorite = reading.favorite_color();
        let is_free = |color: &usize| self.lines.iter().all(|line| line.color != *color);
        let color = [favorite]
            .into_iter()
            .chain(0..Self::MAX_LINES)
            .find(is_free)
            .unwrap_or(favorite);
        self.lines.push(Line { reading, color });
    }

    /// Makes one from the config file possible, whatever was written there.
    fn repair(&mut self) {
        self.set_size(self.columns, self.rows);
        let lines = std::mem::take(&mut self.lines);
        for line in lines {
            let fits = self
                .scale()
                .is_none_or(|scale| scale == line.reading.scale());
            if fits && !self.shows(&line.reading) && self.lines.len() < Self::MAX_LINES {
                self.lines.push(Line {
                    color: line.color % Self::MAX_LINES,
                    ..line
                });
            }
        }
    }

    fn set_size(&mut self, columns: usize, rows: usize) {
        self.columns = columns.clamp(1, Board::MAX_COLUMNS);
        self.rows = rows.clamp(1, Board::MAX_ROWS);
    }
}

/// The blocks in their order, which decides where they are.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "SavedBoard")]
pub struct Board {
    /// Shows lines at round values and moments in the charts, with labels.
    pub grid: bool,
    /// Marks each real sample with a dot.
    pub dots: bool,
    columns: usize,
    blocks: Vec<Block>,
}

/// A [`Board`] as it is in the config file, where it may have been edited into an impossible one.
#[derive(Deserialize)]
struct SavedBoard {
    grid: bool,
    dots: bool,
    columns: usize,
    #[serde(deserialize_with = "valid_items")]
    blocks: Vec<Block>,
}

/// Leaves out the items that make no sense, instead of losing the whole list.
fn valid_items<'de, D: Deserializer<'de>, T: DeserializeOwned>(
    deserializer: D,
) -> Result<Vec<T>, D::Error> {
    let items = Vec::<toml::Value>::deserialize(deserializer)?;
    let valid = items.into_iter().filter_map(|item| {
        item.try_into()
            .inspect_err(|error| log::warn!("ignoring a part of the saved board: {error}"))
            .ok()
    });
    Ok(valid.collect())
}

impl From<SavedBoard> for Board {
    fn from(saved: SavedBoard) -> Self {
        let mut board = Self {
            grid: saved.grid,
            dots: saved.dots,
            columns: 1,
            blocks: Vec::new(),
        };
        board.set_columns(saved.columns);
        for mut block in saved.blocks {
            block.repair();
            if board.block(block.id).is_some() {
                block.id = board.unused_id();
            }
            board.blocks.push(block);
        }
        board
    }
}

impl Default for Board {
    /// Blocks to fill in.
    fn default() -> Self {
        Self {
            grid: true,
            // In charts this narrow, they would touch.
            dots: false,
            columns: 2,
            blocks: (0..4).map(Block::empty).collect(),
        }
    }
}

impl Board {
    pub const MAX_COLUMNS: usize = 4;
    pub const MAX_ROWS: usize = 4;

    /// How many there are if the page is wide enough.
    pub fn columns(&self) -> usize {
        self.columns
    }

    pub fn set_columns(&mut self, columns: usize) {
        self.columns = columns.clamp(1, Self::MAX_COLUMNS);
    }

    pub fn blocks(&self) -> &[Block] {
        &self.blocks
    }

    pub fn block(&self, id: u32) -> Option<&Block> {
        self.blocks.iter().find(|block| block.id == id)
    }

    fn block_mut(&mut self, id: u32) -> Option<&mut Block> {
        self.blocks.iter_mut().find(|block| block.id == id)
    }

    fn unused_id(&self) -> u32 {
        (0..)
            .find(|id| self.block(*id).is_none())
            .expect("there are fewer blocks than numbers")
    }

    /// Adds an empty one at the end.
    pub fn add(&mut self) {
        self.blocks.push(Block::empty(self.unused_id()));
    }

    pub fn remove(&mut self, id: u32) {
        self.blocks.retain(|block| block.id != id);
    }

    /// Puts it at `index` in the order, and moves those after it.
    pub fn move_to(&mut self, id: u32, index: usize) {
        if let Some(from) = self.blocks.iter().position(|block| block.id == id) {
            let block = self.blocks.remove(from);
            self.blocks.insert(index.min(self.blocks.len()), block);
        }
    }

    pub fn resize(&mut self, id: u32, columns: usize, rows: usize) {
        if let Some(block) = self.block_mut(id) {
            block.set_size(columns, rows);
        }
    }

    /// Shows a reading in a block, or no longer.
    pub fn toggle(&mut self, id: u32, reading: Reading) {
        if let Some(block) = self.block_mut(id) {
            block.toggle(reading);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Reading::*, *};

    fn readings(board: &Board, id: u32) -> Vec<Reading> {
        let lines = board.block(id).unwrap().lines();
        lines.iter().map(|line| line.reading.clone()).collect()
    }

    fn ids(board: &Board) -> Vec<u32> {
        board.blocks().iter().map(Block::id).collect()
    }

    const RAM: Reading = Memory {
        metric: MemoryMetric::Ram,
    };

    #[test]
    fn a_block_can_mix_readings_and_become_empty_again() {
        let mut board = Board::default();
        board.toggle(0, Cpu);
        board.toggle(0, RAM);
        assert_eq!(readings(&board, 0), [Cpu, RAM]);
        assert!(readings(&board, 1).is_empty());
        board.toggle(0, Cpu);
        board.toggle(0, RAM);
        assert_eq!(board.block(0).unwrap().scale(), None);
    }

    #[test]
    fn a_chart_has_one_scale() {
        let mut board = Board::default();
        let disk = DiskTemperature { disk: "sda".into() };
        for (reading, expected) in [
            (Cpu, vec![Cpu]),
            (CpuTemperature, vec![CpuTemperature]),
            (disk.clone(), vec![disk]),
            (RAM, vec![RAM]),
        ] {
            board.toggle(0, reading);
            assert_eq!(readings(&board, 0), expected);
        }
    }

    #[test]
    fn lines_have_different_colors_and_keep_them() {
        let mut board = Board::default();
        let colors = |board: &Board| -> Vec<usize> {
            let lines = board.block(0).unwrap().lines();
            lines.iter().map(|line| line.color).collect()
        };
        for id in 0..8 {
            board.toggle(0, Core { id: id * 8 });
        }
        assert_eq!(colors(&board), [0, 1, 2, 3, 4, 5, 6, 7]);
        // There is no color left.
        assert!(board.block(0).unwrap().is_full_for(&Cpu));
        board.toggle(0, Cpu);
        assert_eq!(colors(&board).len(), 8);
        assert!(!board.block(0).unwrap().is_full_for(&CpuTemperature));

        board.toggle(0, Core { id: 16 });
        assert_eq!(colors(&board), [0, 1, 3, 4, 5, 6, 7]);
        board.toggle(0, Cpu);
        assert_eq!(colors(&board), [0, 1, 3, 4, 5, 6, 7, 2]);
    }

    #[test]
    fn blocks_are_added_moved_and_removed() {
        let mut board = Board::default();
        assert_eq!(ids(&board), [0, 1, 2, 3]);
        board.move_to(0, 2);
        assert_eq!(ids(&board), [1, 2, 0, 3]);
        board.move_to(3, 0);
        assert_eq!(ids(&board), [3, 1, 2, 0]);
        board.move_to(9, 0);
        board.remove(1);
        board.add();
        board.add();
        assert_eq!(ids(&board), [3, 2, 0, 1, 4]);
        board.resize(4, 0, 100);
        let block = board.block(4).unwrap();
        assert_eq!((block.columns(), block.rows()), (1, Board::MAX_ROWS));
    }

    #[test]
    fn a_board_edited_by_hand_stays_possible() {
        let board: Board = toml::from_str(
            r#"
            grid = false
            dots = true
            columns = 99
            [[blocks]]
            id = 1
            columns = 0
            rows = 2
            lines = [
                { reading = { of = "cpu" }, color = 9 },
                { reading = { of = "cpu" }, color = 2 },
                { reading = { of = "crystal-ball" }, color = 2 },
                { reading = { of = "cpu-temperature" }, color = 3 },
                { reading = { of = "core", id = 3 }, color = 3 },
            ]
            [[blocks]]
            id = "what"
            [[blocks]]
            id = 1
            columns = 2
            rows = 1
            lines = []
            "#,
        )
        .unwrap();
        assert_eq!(board.columns(), Board::MAX_COLUMNS);
        assert_eq!(ids(&board), [1, 0]);
        assert_eq!(board.blocks()[0].columns(), 1);
        assert_eq!(readings(&board, 1), [Cpu, Core { id: 3 }]);
        assert_eq!(board.blocks()[0].lines()[0].color, 1);
    }
}
