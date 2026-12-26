use std::{
    collections::HashMap,
    fs::{self, File},
    io::{self, Read},
    sync::Arc,
    time::{Duration, Instant},
};

use monitor_core::{
    Cadence, Collector, Failure, FailureCause, FailureLog, LiveProcess, LoadFailure, ProcessInfo,
    ProcessListSnapshot, ProcessState, Step,
};

use crate::stat;

/// Every process, busiest first.
pub struct ProcessCollector {
    cadence: Cadence,
    page_size: u64,
    /// Total clock ticks across all cores at the reference sample.
    previous_ticks: Option<u64>,
    known: HashMap<u32, Known>,
    buffer: Vec<u8>,
    /// Of what is read only once.
    lasting_failures: FailureLog,
    failures: FailureLog,
}

/// What is remembered about a process between samples.
struct Known {
    /// Tells a process from an earlier one that had the same PID.
    start_time: u64,
    name: Arc<str>,
    ticks: u64,
    cpu: Option<f32>,
}

impl ProcessCollector {
    pub fn new() -> Self {
        let mut lasting_failures = FailureLog::default();
        Self {
            cadence: Cadence::new(Duration::from_secs(2)),
            page_size: load_page_size(&mut lasting_failures),
            previous_ticks: None,
            known: HashMap::new(),
            buffer: Vec::with_capacity(1024),
            lasting_failures,
            failures: FailureLog::default(),
        }
    }

    /// Reads one process. `None` if it exited in the meantime, which is routine.
    fn read_process(&mut self, pid: u32) -> Result<Option<(ProcStat, Pages)>, FailureCause> {
        let Some(stat) = read_stat_into(pid, &mut self.buffer)? else {
            return Ok(None);
        };
        if !read_into(&format!("/proc/{pid}/statm"), &mut self.buffer)? {
            return Ok(None);
        }
        let pages = parse_pages(&String::from_utf8_lossy(&self.buffer));
        Ok(Some((stat, pages.ok_or(FailureCause::Malformed)?)))
    }
}

impl Default for ProcessCollector {
    fn default() -> Self {
        Self::new()
    }
}

impl LoadFailure for ProcessCollector {
    fn load_failures(&self) -> Vec<Failure> {
        [&self.lasting_failures, &self.failures]
            .into_iter()
            .flat_map(FailureLog::failures)
            .cloned()
            .collect()
    }
}

impl Collector for ProcessCollector {
    type Output = ProcessListSnapshot;

    fn interval(&self) -> Duration {
        self.cadence.interval()
    }

    fn collect(&mut self) -> ProcessListSnapshot {
        let step = self.cadence.step(Instant::now());
        self.failures.clear();
        let system = self.failures.load("CPU usage", stat::PATH, stat::read());
        let ticks = system.as_ref().map(|times| times.all.total);
        // Average ticks per core since the reference sample, i.e. 100% of one core.
        let core_ticks = match (step, &system, self.previous_ticks) {
            (Step::Delta, Some(system), Some(previous)) => Some(
                system.all.total.saturating_sub(previous) as f32 / system.cores.len().max(1) as f32,
            ),
            _ => None,
        };

        let pids = self.failures.load("Processes", "/proc", list_pids());
        let mut known = HashMap::with_capacity(self.known.len());
        let mut processes = Vec::with_capacity(self.known.len());
        // There may be hundreds, so they make up a single failure, with the cause of the first.
        let mut unreadable: Option<(usize, u32, FailureCause)> = None;
        for pid in pids.into_iter().flatten() {
            let (stat, pages) = match self.read_process(pid) {
                Ok(Some(process)) => process,
                Ok(None) => continue,
                Err(cause) => {
                    unreadable.get_or_insert((0, pid, cause)).0 += 1;
                    continue;
                }
            };
            let (state, parent) = (stat.state, stat.parent);
            let live = LiveProcess {
                start_time: stat.start_time,
            };
            let previous = self
                .known
                .remove(&pid)
                .filter(|known| known.start_time == stat.start_time);
            let entry = track(stat, previous, step, core_ticks);
            processes.push(ProcessInfo {
                pid,
                name: entry.name.clone(),
                parent: Some(parent),
                cpu: entry.cpu,
                rss_bytes: pages.resident * self.page_size,
                own_bytes: Some(pages.own * self.page_size),
                state,
                live: Some(live),
            });
            known.insert(pid, entry);
        }
        self.known = known;
        if let Some((count, pid, cause)) = unreadable {
            let what = format!("Unreadable processes ({count})");
            self.failures.add(what, format!("/proc/{pid}"), cause);
        }
        if step != Step::TooSoon {
            self.previous_ticks = ticks;
        }

        sort_busiest_first(&mut processes);
        ProcessListSnapshot { processes }
    }
}

fn track(stat: ProcStat, previous: Option<Known>, step: Step, core_ticks: Option<f32>) -> Known {
    let Some(previous) = previous else {
        return Known {
            start_time: stat.start_time,
            name: stat.name.into(),
            ticks: stat.ticks,
            cpu: None,
        };
    };
    let (ticks, cpu) = match step {
        Step::TooSoon => (previous.ticks, previous.cpu),
        Step::Baseline => (stat.ticks, None),
        Step::Delta => {
            let used = stat.ticks.saturating_sub(previous.ticks) as f32;
            let cpu = core_ticks
                .filter(|ticks| *ticks > 0.)
                .map(|ticks| used / ticks * 100.);
            (stat.ticks, cpu)
        }
    };
    Known {
        start_time: stat.start_time,
        // Processes can rename themselves; otherwise share the existing allocation.
        name: if *previous.name == *stat.name {
            previous.name
        } else {
            stat.name.into()
        },
        ticks,
        cpu,
    }
}

fn sort_busiest_first(processes: &mut [ProcessInfo]) {
    processes.sort_unstable_by(|a, b| {
        let cpu = |p: &ProcessInfo| p.cpu.unwrap_or(0.);
        cpu(b)
            .total_cmp(&cpu(a))
            .then(b.rss_bytes.cmp(&a.rss_bytes))
            .then(a.pid.cmp(&b.pid))
    });
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct ProcStat {
    name: String,
    pub state: ProcessState,
    /// PID of its parent.
    pub parent: u32,
    /// User plus system time, in clock ticks.
    ticks: u64,
    pub start_time: u64,
}

/// How many pages of memory a process has.
#[derive(Debug, PartialEq, Eq)]
struct Pages {
    resident: u64,
    /// Those that are neither of files nor shared memory. `smaps_rollup` splits the shared ones
    /// fairly, but takes far longer to read, and may not be read for the processes of other users.
    own: u64,
}

pub(crate) fn list_pids() -> Result<impl Iterator<Item = u32>, FailureCause> {
    let entries = fs::read_dir("/proc")?;
    Ok(entries.filter_map(|entry| entry.ok()?.file_name().to_str()?.parse().ok()))
}

/// `None` if the process has exited.
pub(crate) fn read_stat(pid: u32) -> Result<Option<ProcStat>, FailureCause> {
    read_stat_into(pid, &mut Vec::new())
}

fn read_stat_into(pid: u32, buffer: &mut Vec<u8>) -> Result<Option<ProcStat>, FailureCause> {
    if !read_into(&format!("/proc/{pid}/stat"), buffer)? {
        return Ok(None);
    }
    let stat = parse_stat(&String::from_utf8_lossy(buffer));
    stat.map(Some).ok_or(FailureCause::Malformed)
}

fn parse_stat(text: &str) -> Option<ProcStat> {
    // The name is in parentheses and may itself contain spaces and parentheses.
    let open = text.find('(')?;
    let close = text.rfind(')')?;
    let name = text.get(open + 1..close)?.to_owned();
    let mut fields = text.get(close + 1..)?.split_ascii_whitespace();
    // `nth` consumes, so each index is relative to the field before it (numbers as in proc(5)).
    let state = ProcessState::from_letter(fields.next()?.chars().next()?); // 3
    let parent = fields.next()?.parse().ok()?; // 4
    let user: u64 = fields.nth(9)?.parse().ok()?; // 14
    let system: u64 = fields.next()?.parse().ok()?; // 15
    let start_time = fields.nth(6)?.parse().ok()?; // 22
    Some(ProcStat {
        name,
        state,
        parent,
        ticks: user + system,
        start_time,
    })
}

/// `/proc/[pid]/statm`: size resident shared text lib data dt.
fn parse_pages(text: &str) -> Option<Pages> {
    let mut fields = text.split_ascii_whitespace().skip(1);
    let mut next = || fields.next()?.parse::<u64>().ok();
    let (resident, shared) = (next()?, next()?);
    Some(Pages {
        resident,
        // The kernel counts each of them at a slightly different time.
        own: resident.saturating_sub(shared),
    })
}

/// Returns whether the process was still there.
fn read_into(path: &str, buffer: &mut Vec<u8>) -> io::Result<bool> {
    /// "No such process", when it exits between opening the file and reading it.
    const ESRCH: i32 = 3;
    buffer.clear();
    match File::open(path).and_then(|mut file| file.read_to_end(buffer)) {
        Ok(_) => Ok(true),
        Err(error)
            if error.kind() == io::ErrorKind::NotFound || error.raw_os_error() == Some(ESRCH) =>
        {
            Ok(false)
        }
        Err(error) => Err(error),
    }
}

/// Reads the page size from the auxiliary vector, which avoids depending on libc. If that fails,
/// it is the most common one.
pub(crate) fn load_page_size(failures: &mut FailureLog) -> u64 {
    const AUXV: &str = "/proc/self/auxv";
    let size = fs::read(AUXV)
        .map_err(FailureCause::from)
        .and_then(|bytes| parse_page_size(&bytes).ok_or(FailureCause::Malformed));
    failures
        .load("Size of memory pages", AUXV, size)
        .unwrap_or(4096)
}

fn parse_page_size(auxv: &[u8]) -> Option<u64> {
    const AT_PAGESZ: usize = 6;
    const WORD: usize = size_of::<usize>();
    let word = |bytes: &[u8]| Some(usize::from_ne_bytes(bytes.try_into().ok()?));
    auxv.as_chunks::<{ WORD * 2 }>()
        .0
        .iter()
        .find(|pair| word(&pair[..WORD]) == Some(AT_PAGESZ))
        .and_then(|pair| word(&pair[WORD..]))
        .map(|size| size as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    const STAT: &str = "1234 (tmux: (a) b) S 1 1234 1234 0 -1 4194560 900 0 3 0 70 30 5 6 20 0 1 0 \
                        5555 12345678 321 18446744073709551615 1 1 0 0";

    fn stat(name: &str, ticks: u64) -> ProcStat {
        ProcStat {
            name: name.to_owned(),
            state: ProcessState::Running,
            parent: 1,
            ticks,
            start_time: 1,
        }
    }

    #[test]
    fn parses_stat_with_awkward_names() {
        assert_eq!(
            parse_stat(STAT),
            Some(ProcStat {
                name: "tmux: (a) b".to_owned(),
                state: ProcessState::Sleeping,
                parent: 1,
                ticks: 100,
                start_time: 5555,
            })
        );
        assert_eq!(parse_stat("1 (cut short) S 1 2"), None);
        assert_eq!(parse_stat(")("), None);
    }

    #[test]
    fn parses_statm_and_auxv() {
        let pages = |resident, own| Some(Pages { resident, own });
        assert_eq!(parse_pages("5000 321 200 10 0 400 0\n"), pages(321, 121));
        assert_eq!(parse_pages("5000 3 4 10 0 400 0\n"), pages(3, 0));
        assert_eq!(parse_pages("5000 321\n"), None);
        let auxv: Vec<u8> = [3usize, 99, 6, 16384, 0, 0]
            .into_iter()
            .flat_map(usize::to_ne_bytes)
            .collect();
        assert_eq!(parse_page_size(&auxv), Some(16384));
    }

    #[test]
    fn cpu_is_relative_to_one_core() {
        let first = track(stat("a", 100), None, Step::Baseline, None);
        assert_eq!(first.cpu, None);
        // 300 ticks while each core advanced 200: one and a half cores.
        let second = track(stat("a", 400), Some(first), Step::Delta, Some(200.));
        assert_eq!(second.cpu, Some(150.));
        let soon = track(stat("a", 401), Some(second), Step::TooSoon, None);
        assert_eq!((soon.ticks, soon.cpu), (400, Some(150.)));
        let resumed = track(stat("a", 900), Some(soon), Step::Baseline, None);
        assert_eq!((resumed.ticks, resumed.cpu), (900, None));
    }

    #[test]
    fn reads_the_live_system() {
        let mut collector = ProcessCollector::new();
        collector.collect();
        // Keep one core busy so this process has measurable usage.
        let start = Instant::now();
        while start.elapsed() < Duration::from_millis(250) {
            std::hint::spin_loop();
        }
        let snapshot = collector.collect();
        let me = snapshot
            .processes
            .iter()
            .find(|p| p.pid == std::process::id())
            .expect("this process is listed");
        assert!(me.cpu.unwrap() > 20., "{me:?}");
        assert!(me.rss_bytes > 100_000, "{me:?}");
        assert!((1..me.rss_bytes).contains(&me.own_bytes.unwrap()), "{me:?}");
        assert_eq!(me.parent, Some(std::os::unix::process::parent_id()));
    }
}
