//! Finds which processes use a graphics card, and how long they have kept each engine busy.

use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

/// One use of a card by a process, which can have several.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct Client {
    /// The card's PCI address.
    pub(super) card: String,
    pub(super) id: u64,
}

/// Nanoseconds each engine has worked, by the driver's name for it.
pub(super) type EngineTimes = HashMap<String, u64>;
pub(super) type Scan = HashMap<Client, EngineTimes>;

/// Remembers where the clients are: a desktop has thousands of open files, and only a few dozen are
/// clients, so looking through all of them every second would take several percent of a core.
pub(super) struct Clients {
    /// `/proc`, except in tests.
    root: PathBuf,
    searched: Option<Instant>,
    /// Those that existed at the last search.
    processes: HashSet<u32>,
    /// One for each client, even if it has more: they all say the same.
    files: HashMap<Client, PathBuf>,
}

impl Clients {
    /// How long it can take to notice that a process that was already running uses a card. New
    /// processes are noticed at once.
    const SEARCH_EVERY: Duration = Duration::from_secs(10);

    pub(super) fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            searched: None,
            processes: HashSet::new(),
            files: HashMap::new(),
        }
    }

    /// Looks for the clients of every process.
    pub(super) fn scan(&mut self, now: Instant) -> Scan {
        let processes = fs::read_dir(&self.root)
            .into_iter()
            .flatten()
            .filter_map(|entry| entry.ok()?.file_name().to_str()?.parse().ok())
            .collect();
        self.scan_processes(now, processes)
    }

    /// Looks only for the clients of `processes`.
    pub(super) fn scan_processes(&mut self, now: Instant, processes: HashSet<u32>) -> Scan {
        let mut scan = Scan::new();
        self.files.retain(|client, file| {
            // The file may be gone, or be another one by now.
            let Some((found, times)) = read(file).filter(|(found, _)| found == client) else {
                return false;
            };
            scan.insert(found, times);
            true
        });

        let is_search = self
            .searched
            .is_none_or(|last| now.duration_since(last) >= Self::SEARCH_EVERY);
        for process in &processes {
            if is_search || !self.processes.contains(process) {
                self.search(&self.root.join(process.to_string()), &mut scan);
            }
        }
        if is_search {
            self.searched = Some(now);
            self.processes = processes;
        }
        scan
    }

    /// The process a client was found in. It may have been handed on to others too.
    pub(super) fn process(&self, client: &Client) -> Option<u32> {
        let file = self.files.get(client)?.strip_prefix(&self.root).ok()?;
        file.iter().next()?.to_str()?.parse().ok()
    }

    fn search(&mut self, process: &Path, scan: &mut Scan) {
        // Fails for the processes of other users, and for those that just exited.
        let files = fs::read_dir(process.join("fd"))
            .into_iter()
            .flatten()
            .flatten();
        for file in files {
            let is_card = fs::read_link(file.path()).is_ok_and(|path| path.starts_with("/dev/dri"));
            if !is_card {
                continue;
            }
            let info = process.join("fdinfo").join(file.file_name());
            if let Some((client, times)) = read(&info) {
                self.files.entry(client.clone()).or_insert(info);
                scan.insert(client, times);
            }
        }
    }
}

fn read(file: &Path) -> Option<(Client, EngineTimes)> {
    parse(&fs::read_to_string(file).ok()?)
}

fn parse(text: &str) -> Option<(Client, EngineTimes)> {
    let mut card = None;
    let mut id = None;
    let mut times = EngineTimes::new();
    for line in text.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim();
        match key {
            "drm-pdev" => card = Some(value.to_owned()),
            "drm-client-id" => id = value.parse().ok(),
            _ => {
                // The unit tells times from other facts about engines, such as how many there are.
                let time = key
                    .strip_prefix("drm-engine-")
                    .zip(value.strip_suffix(" ns"));
                if let Some((engine, time)) = time {
                    times.insert(engine.to_owned(), time.parse().ok()?);
                }
            }
        }
    }
    let client = Client {
        card: card?,
        id: id?,
    };
    Some((client, times))
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;

    use super::*;

    fn open(root: &Path, process: u32, file: u32, target: &str, client: u64) {
        let process = root.join(process.to_string());
        fs::create_dir_all(process.join("fd")).unwrap();
        fs::create_dir_all(process.join("fdinfo")).unwrap();
        symlink(target, process.join("fd").join(file.to_string())).unwrap();
        let info = format!("drm-client-id:\t{client}\ndrm-pdev:\ta\ndrm-engine-gfx:\t7 ns\n");
        fs::write(process.join("fdinfo").join(file.to_string()), info).unwrap();
    }

    fn ids(scan: &Scan) -> Vec<u64> {
        let mut ids: Vec<_> = scan.keys().map(|client| client.id).collect();
        ids.sort_unstable();
        ids
    }

    #[test]
    fn follows_the_clients_as_they_come_and_go() {
        const CARD: &str = "/dev/dri/renderD128";
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path();
        let start = Instant::now();
        let at = |seconds| start + Duration::from_secs(seconds);
        open(root, 1, 3, CARD, 10);
        open(root, 1, 4, CARD, 10);
        open(root, 1, 5, "/dev/null", 11);
        open(root, 2, 3, CARD, 12);
        fs::create_dir(root.join("sys")).unwrap();
        let mut clients = Clients::new(root);
        let scan = clients.scan(at(0));
        assert_eq!(ids(&scan), [10, 12]);
        let owner = |id| {
            let client = scan.keys().find(|client| client.id == id).unwrap();
            clients.process(client)
        };
        assert_eq!((owner(10), owner(12)), (Some(1), Some(2)));

        // One from a new process, and one from a process that was already there.
        open(root, 3, 3, CARD, 13);
        open(root, 1, 6, CARD, 14);
        assert_eq!(ids(&clients.scan(at(1))), [10, 12, 13]);
        assert_eq!(ids(&clients.scan(at(10))), [10, 12, 13, 14]);

        fs::remove_dir_all(root.join("2")).unwrap();
        // The same file is now another client.
        fs::remove_dir_all(root.join("3")).unwrap();
        open(root, 3, 3, CARD, 15);
        assert_eq!(ids(&clients.scan(at(11))), [10, 14]);
        assert_eq!(ids(&clients.scan(at(20))), [10, 14, 15]);
    }

    #[test]
    fn looks_only_at_the_processes_asked_for() {
        let folder = tempfile::tempdir().unwrap();
        open(folder.path(), 1, 3, "/dev/dri/renderD128", 10);
        open(folder.path(), 2, 3, "/dev/dri/renderD128", 11);
        let mut clients = Clients::new(folder.path());
        let scan = clients.scan_processes(Instant::now(), [2].into());
        assert_eq!(ids(&scan), [11]);
    }

    #[test]
    fn parses_the_use_of_a_card() {
        let (client, times) = parse(
            "pos:\t0\nflags:\t02104002\ndrm-driver:\tamdgpu\ndrm-client-id:\t24\n\
             drm-pdev:\t0000:30:00.0\ndrm-memory-vram:\t1097032 KiB\n\
             drm-engine-gfx:\t3000 ns\ndrm-engine-capacity-gfx:\t2\n",
        )
        .unwrap();
        assert_eq!((client.card.as_str(), client.id), ("0000:30:00.0", 24));
        assert_eq!(times, [("gfx".to_owned(), 3000)].into());
        assert_eq!(parse("pos:\t0\nflags:\t02\n"), None);
    }
}
