//! Which pages the window shows, and how they share it.

use serde::{Deserialize, Serialize};

/// Everything about one topic. Pages are separate: each has its own view and its own config.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Page {
    /// A bit of all the others, and what only the whole computer has.
    System,
    /// Whatever the user puts there, of any machine.
    Expressiveness,
    Cpu,
    Memory,
    Gpu,
    Disks,
    Network,
    Apps,
    Processes,
    Docker,
    /// External Prometheus telemetry sources (`sources.d/*.toml`).
    Sources,
    /// What could not be loaded for the others.
    Failures,
}

impl Page {
    pub const ALL: [Self; 12] = [
        Self::System,
        Self::Expressiveness,
        Self::Cpu,
        Self::Memory,
        Self::Gpu,
        Self::Disks,
        Self::Network,
        Self::Apps,
        Self::Processes,
        Self::Docker,
        Self::Sources,
        Self::Failures,
    ];

    /// Those that are about one machine, so that each machine has them.
    pub const OF_MACHINE: [Self; 11] = [
        Self::System,
        Self::Cpu,
        Self::Memory,
        Self::Gpu,
        Self::Disks,
        Self::Network,
        Self::Apps,
        Self::Processes,
        Self::Docker,
        Self::Sources,
        Self::Failures,
    ];

    /// Those that are about all machines at once.
    pub const GLOBAL: [Self; 1] = [Self::Expressiveness];

    pub fn is_global(self) -> bool {
        Self::GLOBAL.contains(&self)
    }
}

/// One page, or two different ones side by side.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(from = "SavedLayout")]
pub struct Layout {
    first: Page,
    second: Option<Page>,
    /// The first page's share of the width, kept while there is no second one.
    split: f32,
}

/// A [`Layout`] as it is in the config file, where it may have been edited into an impossible one.
#[derive(Deserialize)]
struct SavedLayout {
    first: Page,
    second: Option<Page>,
    split: f32,
}

impl From<SavedLayout> for Layout {
    fn from(saved: SavedLayout) -> Self {
        let mut layout = Self::default();
        layout.show_alone(saved.first);
        if let Some(second) = saved.second {
            layout.show_beside(saved.first, second);
        }
        if saved.split.is_finite() {
            layout.set_split(saved.split);
        }
        layout
    }
}

impl Default for Layout {
    fn default() -> Self {
        Self {
            first: Page::Cpu,
            second: None,
            split: 0.5,
        }
    }
}

impl Layout {
    /// From left to right.
    pub fn pages(&self) -> impl Iterator<Item = Page> + use<> {
        [Some(self.first), self.second].into_iter().flatten()
    }

    pub fn shows(&self, page: Page) -> bool {
        self.pages().any(|shown| shown == page)
    }

    pub fn is_split(&self) -> bool {
        self.second.is_some()
    }

    pub fn split(&self) -> f32 {
        self.split
    }

    pub fn set_split(&mut self, split: f32) {
        self.split = split.clamp(0., 1.);
    }

    pub fn show_alone(&mut self, page: Page) {
        self.first = page;
        self.second = None;
    }

    /// Puts `page` next to `neighbor`, which must be shown and stays where it is. A page that was
    /// already next to it is replaced.
    pub fn show_beside(&mut self, neighbor: Page, page: Page) {
        if page == neighbor {
            return;
        }
        if self.first == neighbor {
            self.second = Some(page);
        } else if self.second == Some(neighbor) {
            self.first = page;
        }
    }

    /// Leaves the other page alone. The last page cannot be closed.
    pub fn close(&mut self, page: Page) {
        if let Some(second) = self.second {
            if self.first == page {
                self.show_alone(second);
            } else if second == page {
                self.second = None;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Page::*, *};

    fn pages(layout: Layout) -> Vec<Page> {
        layout.pages().collect()
    }

    #[test]
    fn every_page_is_either_of_a_machine_or_global() {
        for page in Page::ALL {
            assert_ne!(Page::OF_MACHINE.contains(&page), page.is_global());
        }
    }

    #[test]
    fn a_page_opens_beside_the_one_chosen() {
        let mut layout = Layout::default();
        layout.show_beside(Cpu, Memory);
        assert_eq!(pages(layout), [Cpu, Memory]);

        let mut other = layout;
        other.show_beside(Cpu, Processes);
        assert_eq!(pages(other), [Cpu, Processes]);
        layout.show_beside(Memory, Processes);
        assert_eq!(pages(layout), [Processes, Memory]);
    }

    #[test]
    fn a_page_is_never_shown_twice() {
        let mut layout = Layout::default();
        layout.show_beside(Cpu, Cpu);
        assert_eq!(pages(layout), [Cpu]);
        layout.show_beside(Cpu, Memory);
        layout.show_beside(Memory, Cpu);
        assert_eq!(pages(layout), [Cpu, Memory]);
        // Not shown, so nothing can be beside it.
        layout.show_beside(Processes, Cpu);
        assert_eq!(pages(layout), [Cpu, Memory]);
    }

    #[test]
    fn closing_leaves_the_other_page_and_never_nothing() {
        let mut layout = Layout::default();
        layout.close(Cpu);
        assert_eq!(pages(layout), [Cpu]);
        layout.show_beside(Cpu, Memory);
        layout.close(Processes);
        assert_eq!(pages(layout), [Cpu, Memory]);
        layout.close(Cpu);
        assert_eq!(pages(layout), [Memory]);
        layout.show_beside(Memory, Cpu);
        layout.close(Cpu);
        assert_eq!(pages(layout), [Memory]);
    }
}
