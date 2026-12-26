//! Arranges processes under the ones that started them.

use std::{
    cmp::Ordering,
    collections::{HashMap, HashSet},
};

use monitor_core::ProcessInfo;

/// What a process uses, or several together.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Usage {
    /// `None` if it was measured for none of them.
    pub cpu: Option<f32>,
    /// Memory that processes share counts once for each.
    pub memory: u64,
}

impl Usage {
    pub fn of(process: &ProcessInfo) -> Self {
        Self {
            cpu: process.cpu,
            memory: process.rss_bytes,
        }
    }

    fn add(&mut self, other: Self) {
        self.cpu = match (self.cpu, other.cpu) {
            (Some(a), Some(b)) => Some(a + b),
            (a, b) => a.or(b),
        };
        self.memory += other.memory;
    }
}

/// One line of the list.
#[derive(Debug, Clone, PartialEq)]
pub struct Line {
    /// Of its process, in the snapshot.
    pub index: usize,
    /// How many processes it is under.
    pub depth: usize,
    pub fold: Fold,
    /// Includes what is hidden under it.
    pub usage: Usage,
    /// Whether it was searched for. Otherwise it only shows where one that was belongs.
    pub is_match: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fold {
    /// There is nothing to hide.
    Never,
    Open,
    /// Hides this many processes.
    Closed(usize),
}

/// A process and everything under it.
struct Branch {
    children: Vec<usize>,
    size: usize,
    usage: Usage,
    has_match: bool,
}

/// Parents before children. Siblings are ordered with `compare`, by what their whole branches use:
/// a busy process would otherwise be lost under an idle parent.
///
/// Leaves out the branches in which nothing `is_match`. Hides what is under the PIDs in `folded`;
/// without it, nothing can be hidden.
pub fn arrange(
    processes: &[ProcessInfo],
    is_match: impl Fn(&ProcessInfo) -> bool,
    folded: Option<&HashSet<u32>>,
    compare: impl Fn((&ProcessInfo, Usage), (&ProcessInfo, Usage)) -> Ordering,
) -> Vec<Line> {
    let parents = parents(processes);
    let mut branches: Vec<Branch> = processes
        .iter()
        .map(|process| Branch {
            children: Vec::new(),
            size: 1,
            usage: Usage::of(process),
            has_match: is_match(process),
        })
        .collect();
    let mut roots = Vec::new();
    for (index, parent) in parents.iter().enumerate() {
        match parent {
            Some(parent) => branches[*parent].children.push(index),
            None => roots.push(index),
        }
    }

    // Without recursion, since nothing limits how deep it goes.
    let mut parents_first = roots.clone();
    let mut next = 0;
    while let Some(&index) = parents_first.get(next) {
        parents_first.extend(&branches[index].children);
        next += 1;
    }
    for &index in parents_first.iter().rev() {
        if let Some(parent) = parents[index] {
            let Branch {
                size,
                usage,
                has_match,
                ..
            } = branches[index];
            let parent = &mut branches[parent];
            parent.size += size;
            parent.usage.add(usage);
            parent.has_match |= has_match;
        }
    }

    // Stable, so equal ones stay in the order of the snapshot: busiest first.
    let sort = |siblings: &mut Vec<usize>| {
        let branch = |index: usize| (&processes[index], branches[index].usage);
        siblings.sort_by(|&a, &b| compare(branch(a), branch(b)));
    };
    sort(&mut roots);
    let mut lines = Vec::new();
    // The last one is next.
    let mut waiting: Vec<(usize, usize)> = roots.into_iter().rev().map(|root| (root, 0)).collect();
    while let Some((index, depth)) = waiting.pop() {
        let (process, branch) = (&processes[index], &branches[index]);
        if !branch.has_match {
            continue;
        }
        let fold = match folded {
            Some(folded) if branch.size > 1 => {
                if folded.contains(&process.pid) {
                    Fold::Closed(branch.size - 1)
                } else {
                    Fold::Open
                }
            }
            _ => Fold::Never,
        };
        let is_closed = matches!(fold, Fold::Closed(_));
        lines.push(Line {
            index,
            depth,
            fold,
            usage: if is_closed {
                branch.usage
            } else {
                Usage::of(process)
            },
            is_match: is_match(process),
        });
        if !is_closed {
            let mut children = branch.children.clone();
            sort(&mut children);
            waiting.extend(children.into_iter().rev().map(|child| (child, depth + 1)));
        }
    }
    lines
}

/// The index of the parent of each process, or `None` if it is not listed.
fn parents(processes: &[ProcessInfo]) -> Vec<Option<usize>> {
    let indices: HashMap<u32, usize> = processes
        .iter()
        .enumerate()
        .map(|(index, process)| (process.pid, index))
        .collect();
    let mut parents: Vec<Option<usize>> = processes
        .iter()
        .map(|process| indices.get(&process.parent?).copied())
        .collect();
    // Each process is read at a different time, and PIDs may change hands meanwhile. So they may
    // go around in a circle, which would have no root and not be listed at all.
    let mut seen_from = vec![None; processes.len()];
    for start in 0..processes.len() {
        let mut next = Some(start);
        while let Some(index) = next {
            if let Some(earlier) = seen_from[index] {
                if earlier == start {
                    parents[index] = None;
                }
                break;
            }
            seen_from[index] = Some(start);
            next = parents[index];
        }
    }
    parents
}

#[cfg(test)]
mod tests {
    use monitor_core::ProcessState;

    use super::*;

    fn process(
        pid: u32,
        parent: impl Into<Option<u32>>,
        cpu: impl Into<Option<f32>>,
    ) -> ProcessInfo {
        ProcessInfo {
            pid,
            name: "test".into(),
            parent: parent.into(),
            cpu: cpu.into(),
            rss_bytes: 1,
            own_bytes: None,
            state: ProcessState::Sleeping,
            live: None,
        }
    }

    /// The PID and the depth of each line, busiest branch first.
    fn arranged(
        processes: &[ProcessInfo],
        is_match: impl Fn(&ProcessInfo) -> bool,
        folded: &[u32],
    ) -> Vec<(u32, usize)> {
        let folded = folded.iter().copied().collect();
        lines(processes, is_match, Some(&folded))
            .iter()
            .map(|line| (processes[line.index].pid, line.depth))
            .collect()
    }

    fn lines(
        processes: &[ProcessInfo],
        is_match: impl Fn(&ProcessInfo) -> bool,
        folded: Option<&HashSet<u32>>,
    ) -> Vec<Line> {
        arrange(processes, is_match, folded, |(_, a), (_, b)| {
            b.cpu.partial_cmp(&a.cpu).unwrap()
        })
    }

    fn sample() -> [ProcessInfo; 6] {
        [
            process(20, 1, 30.),
            process(1, 0, 1.),
            process(31, 30, 40.),
            process(30, 1, 0.),
            process(32, 30, None),
            process(2, 0, 0.),
        ]
    }

    #[test]
    fn the_busiest_branch_comes_first() {
        assert_eq!(
            arranged(&sample(), |_| true, &[]),
            [(1, 0), (30, 1), (31, 2), (32, 2), (20, 1), (2, 0)]
        );
    }

    #[test]
    fn a_folded_process_stands_for_what_it_hides() {
        let processes = sample();
        assert_eq!(
            // One that has nothing under it stays as it is.
            arranged(&processes, |_| true, &[30, 20]),
            [(1, 0), (30, 1), (20, 1), (2, 0)]
        );
        let lines = lines(&processes, |_| true, Some(&HashSet::from([30, 20])));
        let folds: Vec<_> = lines.iter().map(|line| line.fold).collect();
        assert_eq!(
            folds,
            [Fold::Open, Fold::Closed(2), Fold::Never, Fold::Never]
        );
        let usage = |cpu, memory| Usage {
            cpu: Some(cpu),
            memory,
        };
        // An open one shows only its own.
        assert_eq!(lines[0].usage, usage(1., 1));
        assert_eq!(lines[1].usage, usage(40., 3));
    }

    #[test]
    fn what_was_not_measured_is_not_zero() {
        let processes = [process(1, 0, None), process(2, 1, None)];
        let lines = lines(&processes, |_| true, Some(&HashSet::from([1])));
        assert_eq!(lines[0].usage.cpu, None);
    }

    #[test]
    fn a_match_keeps_those_it_is_under() {
        let processes = sample();
        let lines = lines(&processes, |process| process.pid == 31, None);
        let found: Vec<_> = lines
            .iter()
            .map(|line| (processes[line.index].pid, line.is_match, line.fold))
            .collect();
        assert_eq!(
            found,
            [
                (1, false, Fold::Never),
                (30, false, Fold::Never),
                (31, true, Fold::Never)
            ]
        );
    }

    #[test]
    fn every_process_is_listed_once_whatever_the_parents() {
        // Its own parent, a circle with one that hangs from it, and an unknown parent.
        let odd = [
            process(1, 1, 0.),
            process(9, 5, 0.),
            process(5, 6, 0.),
            process(6, 5, 0.),
            process(7, None, 0.),
            process(8, 1000, 0.),
        ];
        let mut listed = arranged(&odd, |_| true, &[]);
        listed.sort_unstable();
        assert_eq!(listed, [(1, 0), (5, 0), (6, 1), (7, 0), (8, 0), (9, 1)]);
    }
}
