//! What the user put on the board: the page that starts blank and shows whatever they choose, of any
//! machine.

use monitor_core::{
    DiskMetric, GpuMetric, MemoryMetric, Metric, is_status_metric, split_metric_unit,
};
use monitor_design::ChartStyle;
use serde::{Deserialize, Deserializer, Serialize, de::DeserializeOwned};

use crate::config::LOCAL_SERVER_ID;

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
    CpuPower,
    MemoryPower,
    GpuPower {
        card: String,
    },
    /// What a source measures.
    Source {
        /// Its ID.
        source: String,
        metric: String,
        /// With those of the same metric, they tell it apart.
        labels: Vec<(String, String)>,
        /// Whether it is counted, and shown by how fast that goes.
        rate: bool,
    },
}

/// What a reading is measured in. A chart can have several, except for [`Scale::Status`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scale {
    Percent,
    Celsius,
    /// Its top depends on the values.
    Watts,
    /// Of a source, in the unit that its name ends with. Its top depends on the values.
    Amount {
        unit: Option<&'static str>,
        rate: bool,
    },
    /// Whether something works, which has no amount. It has a chart of its own kind.
    Status,
}

impl Reading {
    pub fn scale(&self) -> Scale {
        match self {
            Self::Cpu
            | Self::Core { .. }
            | Self::Memory { .. }
            | Self::Gpu { .. }
            | Self::Disk { .. } => Scale::Percent,
            Self::CpuTemperature | Self::GpuTemperature { .. } | Self::DiskTemperature { .. } => {
                Scale::Celsius
            }
            Self::CpuPower | Self::MemoryPower | Self::GpuPower { .. } => Scale::Watts,
            Self::Source {
                metric,
                rate: false,
                ..
            } if is_status_metric(metric) => Scale::Status,
            Self::Source { metric, rate, .. } => Scale::Amount {
                unit: split_metric_unit(metric).1,
                rate: *rate,
            },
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
            Self::Cpu | Self::CpuTemperature | Self::CpuPower => 0,
            Self::MemoryPower => 1,
            Self::Core { id } => *id as usize,
            Self::Memory { metric } => 1 + index(*metric),
            Self::Gpu { metric, .. } => 2 + index(*metric),
            Self::GpuTemperature { .. } | Self::GpuPower { .. } => 2,
            Self::Disk { metric, .. } => 3 + index(*metric),
            Self::DiskTemperature { .. } => 3,
            // Different for most, and the same each time.
            Self::Source { metric, labels, .. } => {
                let labels = labels.iter().flat_map(|(_, value)| value.bytes());
                metric.bytes().chain(labels).map(usize::from).sum()
            }
        };
        color % Block::COLORS
    }
}

/// A line of a block.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Line {
    /// The ID of the machine that it is measured on.
    #[serde(default = "local_machine")]
    pub machine: String,
    pub reading: Reading,
    /// Which series color it has. Kept, so that it does not change when other lines come and go.
    pub color: usize,
}

/// A board saved before there were others had only this one.
fn local_machine() -> String {
    LOCAL_SERVER_ID.to_owned()
}

impl Line {
    pub fn is_of(&self, machine: &str, reading: &Reading) -> bool {
        self.machine == machine && self.reading == *reading
    }
}

/// A chart that shows what the user chose, or nothing yet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Block {
    id: u32,
    columns: usize,
    rows: usize,
    /// Boards saved before there were styles have none.
    #[serde(default)]
    style: ChartStyle,
    #[serde(deserialize_with = "valid_items")]
    lines: Vec<Line>,
}

impl Block {
    /// They tell the lines of a chart apart.
    const COLORS: usize = 8;
    /// More would not fit in the largest block.
    const MAX_STATUSES: usize = 32;

    fn empty(id: u32) -> Self {
        Self {
            id,
            columns: 1,
            rows: 1,
            style: ChartStyle::Automatic,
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

    /// How it is drawn, if what it shows can look like that.
    pub fn style(&self) -> ChartStyle {
        self.style
    }

    /// Either all or none say whether something is up or down.
    pub fn lines(&self) -> &[Line] {
        &self.lines
    }

    /// Whether it shows what is up or down, which has a chart of its own kind.
    pub fn is_status(&self) -> bool {
        let first = self.lines.first();
        first.is_some_and(|line| line.reading.scale() == Scale::Status)
    }

    /// Whether `reading` can be with what there is.
    fn goes_with(&self, reading: &Reading) -> bool {
        self.lines.is_empty() || self.is_status() == (reading.scale() == Scale::Status)
    }

    /// The line of a reading, if it has one.
    pub fn line(&self, machine: &str, reading: &Reading) -> Option<&Line> {
        self.lines.iter().find(|line| line.is_of(machine, reading))
    }

    /// The most lines it can show, with those it has.
    pub fn max_lines(&self) -> usize {
        if self.is_status() {
            Self::MAX_STATUSES
        } else {
            Self::COLORS
        }
    }

    pub fn is_full(&self) -> bool {
        self.lines.len() >= self.max_lines()
    }

    /// Whether there is no place for `reading`.
    pub fn is_full_for(&self, machine: &str, reading: &Reading) -> bool {
        self.is_full() && self.line(machine, reading).is_none() && self.goes_with(reading)
    }

    /// Adds or removes it. Those that it cannot be with make way for it.
    fn toggle(&mut self, machine: &str, reading: Reading) {
        if self.line(machine, &reading).is_some() {
            self.lines.retain(|line| !line.is_of(machine, &reading));
            return;
        }
        if self.is_full_for(machine, &reading) {
            return;
        }
        if !self.goes_with(&reading) {
            self.lines.clear();
        }
        let favorite = reading.favorite_color();
        let is_free = |color: &usize| self.lines.iter().all(|line| line.color != *color);
        let color = [favorite]
            .into_iter()
            .chain(0..Self::COLORS)
            .find(is_free)
            .unwrap_or(favorite);
        self.lines.push(Line {
            machine: machine.to_owned(),
            reading,
            color,
        });
    }

    /// Makes one from the config file possible, whatever was written there.
    fn repair(&mut self) {
        self.set_size(self.columns, self.rows);
        let lines = std::mem::take(&mut self.lines);
        for line in lines {
            let fits = self.goes_with(&line.reading);
            let is_new = self.line(&line.machine, &line.reading).is_none();
            if fits && is_new && !self.is_full() {
                self.lines.push(Line {
                    color: line.color % Self::COLORS,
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

    pub fn set_style(&mut self, id: u32, style: ChartStyle) {
        if let Some(block) = self.block_mut(id) {
            block.style = style;
        }
    }

    /// Shows a reading of a machine in a block, or no longer.
    pub fn toggle(&mut self, id: u32, machine: &str, reading: Reading) {
        if let Some(block) = self.block_mut(id) {
            block.toggle(machine, reading);
        }
    }

    /// Whether anything of a machine is shown.
    pub fn uses(&self, machine: &str) -> bool {
        let mut lines = self.blocks.iter().flat_map(Block::lines);
        lines.any(|line| line.machine == machine)
    }

    /// Removes what is of a machine that is no longer there. Another one may get its ID.
    pub fn forget_machine(&mut self, machine: &str) {
        for block in &mut self.blocks {
            block.lines.retain(|line| line.machine != machine);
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

    const PC: &str = LOCAL_SERVER_ID;

    #[test]
    fn a_block_can_mix_readings_and_become_empty_again() {
        let mut board = Board::default();
        board.toggle(0, PC, Cpu);
        board.toggle(0, PC, RAM);
        assert_eq!(readings(&board, 0), [Cpu, RAM]);
        assert!(readings(&board, 1).is_empty());
        board.toggle(0, PC, Cpu);
        board.toggle(0, PC, RAM);
        assert!(board.block(0).unwrap().lines().is_empty());
    }

    fn source(metric: &str, rate: bool) -> Reading {
        Source {
            source: "api".into(),
            metric: metric.into(),
            labels: vec![("app".into(), "shop".into())],
            rate,
        }
    }

    #[test]
    fn a_board_from_before_there_were_styles_still_loads() {
        let saved = r#"
            grid = true
            dots = false
            columns = 1
            [[blocks]]
            id = 4
            columns = 1
            rows = 2
            lines = [{ machine = "local", color = 0, reading = { of = "cpu" } }]
        "#;
        let board: Board = toml::from_str(saved).unwrap();
        let block = board.block(4).unwrap();
        assert_eq!(block.lines().len(), 1);
        assert_eq!(block.style(), ChartStyle::Automatic);
    }

    #[test]
    fn a_chart_can_have_any_amounts() {
        let mut board = Board::default();
        let all = [
            Cpu,
            CpuTemperature,
            DiskTemperature { disk: "sda".into() },
            RAM,
            source("latency_ms", false),
            source("jobs_total", true),
        ];
        for reading in &all {
            board.toggle(0, PC, reading.clone());
        }
        assert_eq!(readings(&board, 0), all);
        board.set_style(0, ChartStyle::Dense);
        assert_eq!(board.block(0).unwrap().style(), ChartStyle::Dense);
    }

    #[test]
    fn what_is_up_or_down_never_shares_a_chart_with_anything_else() {
        let mut board = Board::default();
        for name in ["dependency_up", "up"] {
            board.toggle(0, PC, source(name, false));
        }
        assert!(board.block(0).unwrap().is_status());
        assert_eq!(readings(&board, 0).len(), 2);
        // It has no unit either, but it is an amount.
        board.toggle(0, PC, source("jobs", false));
        assert_eq!(readings(&board, 0), [source("jobs", false)]);
        board.toggle(0, PC, source("up", false));
        assert_eq!(readings(&board, 0), [source("up", false)]);

        // They need no colors to be told apart.
        for id in 0..12 {
            board.toggle(0, PC, source(&format!("service_{id}_up"), false));
        }
        assert_eq!(readings(&board, 0).len(), 13);
    }

    #[test]
    fn the_same_reading_of_two_machines_is_two_lines() {
        let mut board = Board::default();
        board.toggle(0, PC, Cpu);
        board.toggle(0, "remote-1", Cpu);
        board.toggle(1, "remote-1", RAM);
        let lines = board.block(0).unwrap().lines();
        assert_eq!(lines.len(), 2);
        assert_ne!(lines[0].color, lines[1].color);
        assert!(board.uses("remote-1") && !board.uses("remote-2"));

        board.toggle(0, PC, Cpu);
        assert_eq!(board.block(0).unwrap().lines()[0].machine, "remote-1");
        board.forget_machine("remote-1");
        assert!(!board.uses("remote-1"));
        assert_eq!(board.blocks().len(), 4, "the blocks stay");
    }

    #[test]
    fn a_board_from_before_there_were_other_machines_is_of_this_one() {
        let source = |metric: &str| {
            format!(
                "{{ reading = {{ of = 'source', source = 'api', metric = '{metric}', \
                 labels = [], rate = false }}, color = 1 }}"
            )
        };
        let (up, jobs) = (source("dependency_up"), source("jobs"));
        let board: Board = toml::from_str(&format!(
            "grid = true\ndots = false\ncolumns = 2\n\
             blocks = [{{ id = 0, columns = 1, rows = 1, lines = [{up}, {jobs}] }}]"
        ))
        .unwrap();
        let block = board.block(0).unwrap();
        assert_eq!(block.lines().len(), 1, "they could once be mixed");
        assert_eq!(block.lines()[0].machine, PC);
        assert!(block.is_status());
        assert_eq!(block.style(), ChartStyle::Automatic);
    }

    #[test]
    fn lines_have_different_colors_and_keep_them() {
        let mut board = Board::default();
        let colors = |board: &Board| -> Vec<usize> {
            let lines = board.block(0).unwrap().lines();
            lines.iter().map(|line| line.color).collect()
        };
        for id in 0..8 {
            board.toggle(0, PC, Core { id: id * 8 });
        }
        assert_eq!(colors(&board), [0, 1, 2, 3, 4, 5, 6, 7]);
        // There is no color left.
        assert!(board.block(0).unwrap().is_full_for(PC, &Cpu));
        board.toggle(0, PC, Cpu);
        assert_eq!(colors(&board).len(), 8);
        assert!(board.block(0).unwrap().is_full_for(PC, &CpuTemperature));
        // It would take the place of all.
        assert!(
            !board
                .block(0)
                .unwrap()
                .is_full_for(PC, &source("up", false))
        );

        board.toggle(0, PC, Core { id: 16 });
        assert_eq!(colors(&board), [0, 1, 3, 4, 5, 6, 7]);
        board.toggle(0, PC, Cpu);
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
        assert_eq!(readings(&board, 1), [Cpu, CpuTemperature, Core { id: 3 }]);
        assert_eq!(board.blocks()[0].lines()[0].color, 1);
    }
}
