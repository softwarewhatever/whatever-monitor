//! The containers and images of Docker, if it is installed.

mod api;
mod control;
mod locate;

use std::{
    collections::HashMap,
    io, mem,
    sync::Arc,
    time::{Duration, Instant},
};

use monitor_core::{
    Cadence, Collector, ContainerInfo, ContainerState, DockerSnapshot, DockerStatus, Failure,
    FailureCause, FailureLog, ImageInfo, LiveContainer, LiveImage, LoadFailure, Step,
};
use serde::Deserialize;

use api::{Api, ApiError};
use locate::{Docker, HOST, Locator};

pub use control::{resume_container, run_image, start_container, stop_containers};

/// How often to see whether Docker has been installed or started.
const IDLE_INTERVAL: Duration = Duration::from_secs(5);
/// Docker adds up the size of each image anew, which takes it much longer than all the rest.
const IMAGES_EVERY: Duration = Duration::from_secs(10);
/// If it takes longer, it hangs. The collector must not.
const TIMEOUT: Duration = Duration::from_secs(5);

/// What Docker has and what each container uses. Never starts Docker by asking.
pub struct DockerCollector {
    cadence: Cadence,
    locator: Locator,
    /// When the CPU time of each container was last read, and what it was in nanoseconds. By ID.
    previous: HashMap<String, (Instant, u64)>,
    /// When they were loaded, and what they were.
    images: Option<(Instant, Vec<ImageInfo>)>,
    latest: DockerSnapshot,
    failures: FailureLog,
}

impl DockerCollector {
    pub fn new() -> Self {
        Self {
            cadence: Cadence::new(Duration::from_secs(3)),
            locator: Locator::default(),
            previous: HashMap::new(),
            images: None,
            latest: without_lists(DockerStatus::NotInstalled),
            failures: FailureLog::default(),
        }
    }

    fn load(&mut self, docker: Docker, step: Step, now: Instant) -> DockerSnapshot {
        let socket = match docker {
            Docker::NotInstalled => return without_lists(DockerStatus::NotInstalled),
            Docker::NotRunning => return without_lists(DockerStatus::NotRunning),
            Docker::Elsewhere(host) => {
                let source = format!("{HOST}={host}");
                self.failures
                    .add("Docker", source, FailureCause::Unsupported);
                return without_lists(DockerStatus::Unreachable);
            }
            Docker::At(socket) => socket,
        };
        let source = socket.display().to_string();
        let api = Api {
            socket,
            timeout: TIMEOUT,
        };
        let containers = match api.get::<Vec<Container>>(CONTAINERS) {
            Ok(containers) => Some(containers),
            Err(ApiError::Io(error)) => {
                let status = match error.kind() {
                    // It stopped just now, or left its socket behind.
                    io::ErrorKind::ConnectionRefused | io::ErrorKind::NotFound => {
                        return without_lists(DockerStatus::NotRunning);
                    }
                    io::ErrorKind::PermissionDenied => DockerStatus::Denied,
                    _ => DockerStatus::Unreachable,
                };
                self.failures
                    .add("Docker", source, ApiError::Io(error).into());
                return without_lists(status);
            }
            Err(error) => {
                self.failures
                    .add("Containers", format!("{source} {CONTAINERS}"), error.into());
                None
            }
        };
        DockerSnapshot {
            status: DockerStatus::Running,
            containers: containers.map(|containers| self.measure(&api, containers, step)),
            images: self.load_images(&api, now),
        }
    }

    /// Adds what each container uses.
    fn measure(&mut self, api: &Api, containers: Vec<Container>, step: Step) -> Vec<ContainerInfo> {
        let mut previous = mem::take(&mut self.previous);
        if step != Step::Delta {
            previous.clear();
        }
        // There may be many, so they make up a single failure per kind, with the cause of the first.
        let (mut unreadable, mut without_memory) = (None, None);
        let mut measured = Vec::with_capacity(containers.len());
        for container in containers {
            let mut info = container.describe();
            // If Docker hangs, waiting for it once is enough.
            if info.state.is_up() && unreadable.is_none() {
                let path = format!(
                    "/containers/{}/stats?stream=false&one-shot=true",
                    container.id
                );
                match api.get::<Stats>(&path) {
                    Ok(stats) => {
                        let (now, used) = (Instant::now(), stats.cpu_stats.cpu_usage.total_usage);
                        let before = previous.remove(&container.id);
                        info.cpu = before.and_then(|before| usage(before, (now, used)));
                        self.previous.insert(container.id, (now, used));
                        info.memory = stats.memory_stats.used();
                        // It stops being measured as soon as it ends.
                        if info.memory.is_none() && used > 0 {
                            without_memory.get_or_insert(path);
                        }
                    }
                    // It was removed since they were listed.
                    Err(ApiError::Refused { status: 404, .. }) => {}
                    Err(error) => unreadable = Some((path, error)),
                }
            }
            measured.push(info);
        }
        if let Some((path, error)) = unreadable {
            self.failures
                .add("CPU and memory of containers", path, error.into());
        }
        if let Some(path) = without_memory {
            self.failures
                .add("Memory of containers", path, FailureCause::Missing);
        }
        measured
    }

    fn load_images(&mut self, api: &Api, now: Instant) -> Option<Vec<ImageInfo>> {
        let is_recent = |then: Instant| now.duration_since(then) < IMAGES_EVERY;
        if !self
            .images
            .as_ref()
            .is_some_and(|(then, _)| is_recent(*then))
        {
            let source = format!("{} {IMAGES}", api.socket.display());
            let images = api.get::<Vec<Image>>(IMAGES).map_err(Into::into);
            let images = self.failures.load("Images", source, images);
            self.images = images.map(|images| {
                let images = images.into_iter().map(Image::describe);
                (now, images.collect())
            });
        }
        self.images.as_ref().map(|(_, images)| images.clone())
    }
}

impl Default for DockerCollector {
    fn default() -> Self {
        Self::new()
    }
}

impl LoadFailure for DockerCollector {
    fn load_failures(&self) -> Vec<Failure> {
        self.failures.failures().to_vec()
    }
}

impl Collector for DockerCollector {
    type Output = DockerSnapshot;

    fn interval(&self) -> Duration {
        match self.latest.status {
            DockerStatus::Running => self.cadence.interval(),
            _ => IDLE_INTERVAL,
        }
    }

    fn collect(&mut self) -> DockerSnapshot {
        let now = Instant::now();
        let step = self.cadence.step(now);
        if step != Step::TooSoon {
            self.failures.clear();
            let docker = self.locator.locate();
            self.latest = self.load(docker, step, now);
            if self.latest.status != DockerStatus::Running {
                // Neither may be the same once it runs again.
                self.previous.clear();
                self.images = None;
            }
        }
        self.latest.clone()
    }
}

fn without_lists(status: DockerStatus) -> DockerSnapshot {
    DockerSnapshot {
        status,
        containers: None,
        images: None,
    }
}

/// In percent of one core. `None` if the container was restarted in between, which starts its time
/// over.
fn usage(before: (Instant, u64), now: (Instant, u64)) -> Option<f32> {
    let used = now.1.checked_sub(before.1)?;
    let elapsed = now.0.duration_since(before.0).as_nanos();
    (elapsed > 0).then_some((used as f64 / elapsed as f64 * 100.) as f32)
}

/// "sha256:742f40ea20b9ff2f..." as "742f40ea20b9".
fn short(id: &str) -> Arc<str> {
    let digits = id.split_once(':').map_or(id, |(_, digits)| digits);
    digits.get(..12).unwrap_or(digits).into()
}

const CONTAINERS: &str = "/containers/json?all=true";
const IMAGES: &str = "/images/json";

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Container {
    id: String,
    names: Option<Vec<String>>,
    image: String,
    #[serde(rename = "ImageID")]
    image_id: String,
    state: String,
    status: String,
}

impl Container {
    fn describe(&self) -> ContainerInfo {
        let id = short(&self.id);
        // A container that links to it adds a name with one more slash.
        let names = self.names.iter().flatten();
        let mut names = names.filter_map(|name| name.strip_prefix('/'));
        let name = names.find(|name| !name.contains('/'));
        ContainerInfo {
            name: name.map_or_else(|| id.clone(), Into::into),
            id,
            image: match self.image.starts_with("sha256:") {
                true => short(&self.image),
                false => self.image.as_str().into(),
            },
            image_id: short(&self.image_id),
            state: match self.state.as_str() {
                "created" => ContainerState::Created,
                "running" => ContainerState::Running,
                "paused" => ContainerState::Paused,
                "restarting" => ContainerState::Restarting,
                "exited" => ContainerState::Exited,
                "removing" => ContainerState::Removing,
                "dead" => ContainerState::Dead,
                _ => ContainerState::Other,
            },
            status: self.status.as_str().into(),
            cpu: None,
            memory: None,
            live: Some(LiveContainer {
                id: self.id.as_str().into(),
            }),
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Image {
    id: String,
    repo_tags: Option<Vec<String>>,
    size: u64,
}

impl Image {
    fn describe(self) -> ImageInfo {
        let tags = self.repo_tags.into_iter().flatten();
        let tags: Vec<Arc<str>> = tags
            // How older versions say that there is none.
            .filter(|tag| tag != "<none>:<none>")
            .map(Into::into)
            .collect();
        let reference = tags.first().cloned();
        ImageInfo {
            id: short(&self.id),
            tags,
            size: self.size,
            live: Some(LiveImage {
                reference: reference.unwrap_or_else(|| self.id.into()),
            }),
        }
    }
}

#[derive(Deserialize)]
struct Stats {
    cpu_stats: CpuStats,
    memory_stats: MemoryStats,
}

#[derive(Deserialize)]
struct CpuStats {
    cpu_usage: CpuTime,
}

#[derive(Deserialize)]
struct CpuTime {
    /// In nanoseconds, since the container started.
    total_usage: u64,
}

/// Empty if the system does not measure memory, or the container has just ended.
#[derive(Deserialize)]
struct MemoryStats {
    usage: Option<u64>,
    #[serde(default)]
    stats: HashMap<String, u64>,
}

impl MemoryStats {
    /// Without the cache, but with shared memory, as for the apps.
    fn used(&self) -> Option<u64> {
        let part = |name: &str| self.stats.get(name).copied();
        let cache = match (part("file"), part("slab_reclaimable"), part("shmem")) {
            (Some(file), Some(slab), Some(shared)) => (file + slab).saturating_sub(shared),
            // The first version of cgroups names them differently, and has no such details.
            _ => part("total_inactive_file")?,
        };
        Some(self.usage?.saturating_sub(cache))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    };

    use super::{api::testing::fake_docker, *};

    const CONTAINERS_ANSWER: &str = r#"[
        {"Id":"3c8ca5693ebd317549a8", "Names":["/web/db","/db"], "Image":"postgres:17",
         "ImageID":"sha256:742f40ea20b9ff2ff31d", "State":"running", "Status":"Up 2 days"},
        {"Id":"8de1663bc33b694b0ae2", "Names":null, "Image":"sha256:d23d23ce02c8cc96416d",
         "ImageID":"sha256:d23d23ce02c8cc96416d", "State":"exited", "Status":"Exited (0) ago"}
    ]"#;
    const IMAGES_ANSWER: &str = r#"[
        {"Id":"sha256:742f40ea20b9ff2ff31d", "RepoTags":["postgres:17"], "Size":423992938},
        {"Id":"sha256:d23d23ce02c8cc96416d", "RepoTags":["<none>:<none>"], "Size":5},
        {"Id":"sha256:111111111111cc96416d", "RepoTags":null, "Size":6}
    ]"#;

    fn stats(nanoseconds: u64) -> String {
        format!(
            r#"{{"cpu_stats":{{"cpu_usage":{{"total_usage":{nanoseconds}}}}},
                "memory_stats":{{"usage":100,
                "stats":{{"file":40,"slab_reclaimable":4,"shmem":10,"anon":50}}}}}}"#
        )
    }

    fn whats(collector: &DockerCollector) -> Vec<String> {
        let failures = collector.load_failures().into_iter();
        failures.map(|failure| failure.what.to_string()).collect()
    }

    #[test]
    fn shows_what_docker_has_and_what_it_uses() {
        let folder = tempfile::tempdir().unwrap();
        let time = Arc::new(AtomicU64::new(1_000));
        let shared = time.clone();
        let (api, requests) = fake_docker(folder.path(), move |request| {
            let answer = match request {
                "GET /containers/json?all=true" => CONTAINERS_ANSWER.into(),
                "GET /images/json" => IMAGES_ANSWER.into(),
                "GET /containers/3c8ca5693ebd317549a8/stats?stream=false&one-shot=true" => {
                    stats(shared.load(Ordering::Relaxed))
                }
                other => panic!("{other}"),
            };
            (200, answer)
        });
        let docker = Docker::At(api.socket);
        let mut collector = DockerCollector::new();
        let start = Instant::now();
        let snapshot = collector.load(docker.clone(), Step::Baseline, start);
        assert_eq!(snapshot.status, DockerStatus::Running);
        let containers = snapshot.containers.unwrap();
        let [db, other] = &containers[..] else {
            panic!("{containers:?}");
        };
        assert_eq!((&*db.id, &*db.name), ("3c8ca5693ebd", "db"));
        assert_eq!((&*db.image, &*db.image_id), ("postgres:17", "742f40ea20b9"));
        assert_eq!(&*db.live.as_ref().unwrap().id, "3c8ca5693ebd317549a8");
        assert_eq!((db.state, db.cpu), (ContainerState::Running, None));
        assert_eq!(db.memory, Some(66));
        assert_eq!(
            (&*other.name, &*other.image),
            ("8de1663bc33b", "d23d23ce02c8")
        );
        assert_eq!((other.cpu, other.memory), (None, None));

        let images = snapshot.images.unwrap();
        let references = images.iter().map(|image| {
            let live = image.live.as_ref().unwrap();
            (image.tags.len(), &*live.reference)
        });
        assert_eq!(
            references.collect::<Vec<_>>(),
            [
                (1, "postgres:17"),
                (0, "sha256:d23d23ce02c8cc96416d"),
                (0, "sha256:111111111111cc96416d"),
            ]
        );

        time.store(2_000, Ordering::Relaxed);
        let cpu = |snapshot: DockerSnapshot| snapshot.containers.unwrap()[0].cpu;
        assert!(cpu(collector.load(docker.clone(), Step::Delta, start)).unwrap() > 0.);
        // It was restarted.
        time.store(5, Ordering::Relaxed);
        assert_eq!(
            cpu(collector.load(docker.clone(), Step::Delta, start)),
            None
        );
        // After a pause it starts over.
        time.store(10, Ordering::Relaxed);
        assert_eq!(
            cpu(collector.load(docker.clone(), Step::Baseline, start)),
            None
        );
        assert!(collector.load_failures().is_empty());

        // The images are not asked for each time.
        let asked = || {
            let requests = requests.lock().unwrap();
            requests
                .iter()
                .filter(|it| *it == "GET /images/json")
                .count()
        };
        assert_eq!(asked(), 1);
        collector.load(docker, Step::Delta, start + IMAGES_EVERY);
        assert_eq!(asked(), 2);
    }

    #[test]
    fn says_what_it_could_not_load() {
        let folder = tempfile::tempdir().unwrap();
        let (api, _) = fake_docker(folder.path(), |request| match request {
            "GET /containers/json?all=true" => (200, CONTAINERS_ANSWER.into()),
            "GET /images/json" => (500, r#"{"message":"broken"}"#.into()),
            _ => (
                200,
                r#"{"cpu_stats":{"cpu_usage":{"total_usage":7}},"memory_stats":{}}"#.into(),
            ),
        });
        let mut collector = DockerCollector::new();
        let docker = Docker::At(api.socket);
        let snapshot = collector.load(docker, Step::Baseline, Instant::now());
        assert_eq!(snapshot.status, DockerStatus::Running);
        assert_eq!(snapshot.images, None);
        assert_eq!(snapshot.containers.unwrap()[0].memory, None);
        assert_eq!(whats(&collector), ["Memory of containers", "Images"]);
    }

    #[test]
    fn docker_that_does_not_run_is_not_a_failure() {
        let mut collector = DockerCollector::new();
        let mut load = |docker| {
            let snapshot = collector.load(docker, Step::Baseline, Instant::now());
            assert_eq!((snapshot.containers, snapshot.images), (None, None));
            let failures = whats(&collector);
            collector.failures.clear();
            (snapshot.status, failures.len())
        };
        assert_eq!(load(Docker::NotInstalled), (DockerStatus::NotInstalled, 0));
        assert_eq!(load(Docker::NotRunning), (DockerStatus::NotRunning, 0));
        let gone = Docker::At("/nowhere/docker.sock".into());
        assert_eq!(load(gone), (DockerStatus::NotRunning, 0));
        let remote = Docker::Elsewhere("tcp://10.0.0.1:2375".into());
        assert_eq!(load(remote), (DockerStatus::Unreachable, 1));
    }

    #[test]
    fn knows_both_versions_of_cgroups() {
        let used = |usage, stats: &[(&str, u64)]| {
            let stats = stats
                .iter()
                .map(|(name, value)| ((*name).to_owned(), *value));
            let stats = stats.collect();
            MemoryStats { usage, stats }.used()
        };
        assert_eq!(used(Some(100), &[("total_inactive_file", 30)]), Some(70));
        assert_eq!(used(None, &[("total_inactive_file", 30)]), None);
        assert_eq!(used(Some(100), &[]), None);
    }

    /// Run it with `--ignored --nocapture` to see what this machine reports, and how long it takes.
    #[test]
    #[ignore = "depends on the machine"]
    fn shows_this_machine() {
        let mut collector = DockerCollector::new();
        for _ in 0..3 {
            let start = Instant::now();
            let snapshot = collector.collect();
            println!("{:?}: {:#?}", start.elapsed(), snapshot);
            println!("{:#?}", collector.load_failures());
            std::thread::sleep(collector.interval());
        }
    }
}
