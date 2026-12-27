//! Per-file `sources.d/<id>.toml` configuration store with atomic writes, content hashes, and
//! fault isolation.

use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs,
    io::Write,
    os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
    time::SystemTime,
};

use monitor_core::{
    BrokenSourceFile, MAX_SOURCES, SourceFileBody, SourceProbeResult, SourceSpec, SourcesList,
    StoredSource, validate_source, validate_source_fields, validate_source_id,
};

use crate::{http, prometheus};

const MAX_SAMPLE_METRICS: usize = 24;
static TMP_COUNTER: AtomicU64 = AtomicU64::new(1);

/// Default `sources.d/` folder for the local desktop app ("My PC").
pub fn default_local_sources_dir() -> PathBuf {
    let absolute = |name| {
        env::var_os(name)
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
    };
    absolute("XDG_CONFIG_HOME")
        .or_else(|| Some(absolute("HOME")?.join(".config")))
        .unwrap_or_else(env::temp_dir)
        .join("whatever-monitor/sources.d")
}

/// Default `sources.d/` folder for `whatever-monitor-agent` (root vs. non-root).
pub fn default_agent_sources_dir() -> PathBuf {
    if unsafe { libc::geteuid() } == 0 {
        return PathBuf::from("/etc/whatever-monitor/sources.d");
    }
    default_local_sources_dir()
}

struct StoreInner {
    sources: BTreeMap<String, StoredSource>,
    broken: Vec<BrokenSourceFile>,
    generation: u64,
    dirty_ids: BTreeSet<String>,
    last_dir_mtime: Option<SystemTime>,
}

/// Thread-safe owner of a `sources.d/` directory.
pub struct SourceStore {
    dir: PathBuf,
    allow_remote_targets: bool,
    read_only: bool,
    inner: Mutex<StoreInner>,
}

impl SourceStore {
    pub fn open(dir: PathBuf, allow_remote_targets: bool, read_only: bool) -> Arc<Self> {
        let store = Arc::new(Self {
            dir,
            allow_remote_targets,
            read_only,
            inner: Mutex::new(StoreInner {
                sources: BTreeMap::new(),
                broken: Vec::new(),
                generation: 0,
                dirty_ids: BTreeSet::new(),
                last_dir_mtime: None,
            }),
        });
        store.reload_from_disk();
        store
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn can_configure(&self) -> bool {
        !self.read_only
    }

    pub fn allow_remote_targets(&self) -> bool {
        self.allow_remote_targets
    }

    pub fn generation(&self) -> u64 {
        self.inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .generation
    }

    /// Returns a snapshot of current valid sources, broken files, generation, and IDs modified
    /// since the previous call.
    pub(crate) fn snapshot_for_collector(
        &self,
    ) -> (
        Vec<SourceSpec>,
        Vec<BrokenSourceFile>,
        u64,
        BTreeSet<String>,
    ) {
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let dirty = std::mem::take(&mut inner.dirty_ids);
        let sources = inner
            .sources
            .values()
            .map(|entry| entry.spec.clone())
            .collect();
        (sources, inner.broken.clone(), inner.generation, dirty)
    }

    /// Re-scans `sources.d/` only if its directory modification time changed.
    pub fn maybe_reload_if_dir_changed(&self) {
        let current_mtime = fs::metadata(&self.dir).and_then(|m| m.modified()).ok();
        let last_mtime = self
            .inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .last_dir_mtime;
        if current_mtime != last_mtime {
            self.reload_from_disk();
        }
    }

    /// Scans every `*.toml` file in `sources.d/` independently so one broken file never affects
    /// any other source.
    pub fn reload_from_disk(&self) {
        let mut loaded: BTreeMap<String, StoredSource> = BTreeMap::new();
        let mut broken: Vec<BrokenSourceFile> = Vec::new();
        let dir_mtime = fs::metadata(&self.dir).and_then(|m| m.modified()).ok();

        match fs::read_dir(&self.dir) {
            Ok(entries) => {
                let mut paths = Vec::new();
                for entry in entries.flatten() {
                    let path = entry.path();
                    let Some(filename) = path.file_name().and_then(|n| n.to_str()) else {
                        continue;
                    };
                    if filename.starts_with('.') || !filename.ends_with(".toml") {
                        continue;
                    }
                    paths.push((filename.to_owned(), path));
                }
                paths.sort_by(|a, b| a.0.cmp(&b.0));

                for (filename, path) in paths {
                    match load_one_file(&filename, &path, self.allow_remote_targets) {
                        Ok(stored) => {
                            if loaded.len() >= MAX_SOURCES {
                                broken.push(BrokenSourceFile {
                                    filename,
                                    error: format!("exceeds maximum of {MAX_SOURCES} sources"),
                                });
                            } else {
                                loaded.insert(stored.spec.id.clone(), stored);
                            }
                        }
                        Err(error) => broken.push(BrokenSourceFile { filename, error }),
                    }
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => broken.push(BrokenSourceFile {
                filename: self
                    .dir
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("sources.d")
                    .to_owned(),
                error: format!("could not read directory: {err}"),
            }),
        }

        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let mut changed = inner.broken != broken || inner.sources.len() != loaded.len();
        for (id, entry) in &loaded {
            match inner.sources.get(id) {
                Some(prev) if prev.content_hash == entry.content_hash => {}
                _ => {
                    inner.dirty_ids.insert(id.clone());
                    changed = true;
                }
            }
        }
        let removed: Vec<String> = inner
            .sources
            .keys()
            .filter(|id| !loaded.contains_key(*id))
            .cloned()
            .collect();
        if !removed.is_empty() {
            changed = true;
            inner.dirty_ids.extend(removed);
        }
        inner.sources = loaded;
        inner.broken = broken;
        inner.last_dir_mtime = dir_mtime;
        if changed {
            inner.generation = inner.generation.wrapping_add(1);
        }
    }

    pub fn list(&self) -> SourcesList {
        self.reload_from_disk();
        let inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        SourcesList {
            sources: inner.sources.values().cloned().collect(),
            broken: inner.broken.clone(),
        }
    }

    /// Creates or updates `<sources_dir>/<id>.toml` atomically with `0o600` permissions.
    pub fn upsert(&self, expected_hash: Option<&str>, spec: SourceSpec) -> Result<String, String> {
        if self.read_only {
            return Err("source configuration is read-only on this host".into());
        }
        validate_source(&spec, self.allow_remote_targets)?;
        ensure_dir(&self.dir)?;

        let path = self.dir.join(format!("{}.toml", spec.id));
        if let Ok(meta) = fs::symlink_metadata(&path) {
            if meta.file_type().is_symlink() {
                return Err(format!("refusing to overwrite symlink {}", path.display()));
            }
            let existing_bytes = fs::read(&path)
                .map_err(|err| format!("could not read existing {}: {err}", path.display()))?;
            let existing_hash = content_hash(&existing_bytes);
            match expected_hash {
                Some(expected) if expected == existing_hash => {}
                Some(_) => {
                    return Err(
                        "source file changed on host since it was opened; reload before saving"
                            .into(),
                    );
                }
                None => {
                    return Err(format!("a source with id '{}' already exists", spec.id));
                }
            }
        } else {
            let current_count = self
                .inner
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .sources
                .len();
            if current_count >= MAX_SOURCES {
                return Err(format!("maximum of {MAX_SOURCES} sources reached"));
            }
        }

        let body = spec.to_body();
        let text = toml::to_string_pretty(&body)
            .map_err(|err| format!("could not serialize source TOML: {err}"))?;
        let bytes = text.into_bytes();
        let hash = content_hash(&bytes);

        let seq = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let tmp_path = self
            .dir
            .join(format!(".tmp.{}.{}.{seq}", spec.id, std::process::id()));
        {
            let mut file = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&tmp_path)
                .map_err(|err| format!("could not create temp file: {err}"))?;
            file.write_all(&bytes)
                .and_then(|()| file.sync_all())
                .map_err(|err| {
                    let _ = fs::remove_file(&tmp_path);
                    format!("could not write temp file: {err}")
                })?;
        }
        fs::rename(&tmp_path, &path).map_err(|err| {
            let _ = fs::remove_file(&tmp_path);
            format!("could not commit {}: {err}", path.display())
        })?;

        let stored_spec = SourceSpec::from_body(spec.id.clone(), body);
        let dir_mtime = fs::metadata(&self.dir).and_then(|m| m.modified()).ok();
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        inner.sources.insert(
            spec.id.clone(),
            StoredSource {
                spec: stored_spec,
                content_hash: hash.clone(),
            },
        );
        let filename = format!("{}.toml", spec.id);
        inner.broken.retain(|b| b.filename != filename);
        inner.dirty_ids.insert(spec.id);
        inner.last_dir_mtime = dir_mtime;
        inner.generation = inner.generation.wrapping_add(1);
        Ok(hash)
    }

    /// Deletes either a valid source by `id` or a broken file by its basename (`<name>.toml`).
    pub fn delete(&self, id_or_filename: &str) -> Result<(), String> {
        if self.read_only {
            return Err("source configuration is read-only on this host".into());
        }
        let filename = validate_delete_target(id_or_filename)?;
        let path = self.dir.join(&filename);
        let meta = fs::symlink_metadata(&path)
            .map_err(|err| format!("could not stat '{filename}': {err}"))?;
        if meta.file_type().is_symlink() {
            return Err(format!("refusing to delete symlink '{filename}'"));
        }
        if !meta.file_type().is_file() {
            return Err(format!("refusing to delete non-file '{filename}'"));
        }
        fs::remove_file(&path).map_err(|err| format!("could not delete '{filename}': {err}"))?;

        let dir_mtime = fs::metadata(&self.dir).and_then(|m| m.modified()).ok();
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(stem) = filename.strip_suffix(".toml") {
            inner.sources.remove(stem);
            inner.dirty_ids.insert(stem.to_owned());
        }
        inner.broken.retain(|b| b.filename != filename);
        inner.last_dir_mtime = dir_mtime;
        inner.generation = inner.generation.wrapping_add(1);
        Ok(())
    }

    /// Runs a live scrape probe against `spec` from this host without persisting anything.
    pub fn probe(&self, spec: &SourceSpec) -> SourceProbeResult {
        if let Err(err) = validate_source_fields(spec, self.allow_remote_targets) {
            return SourceProbeResult {
                ok: false,
                http_status: None,
                latency_ms: 0,
                series_count: 0,
                sample_metrics: Vec::new(),
                truncated: false,
                error: Some(err),
            };
        }

        let response = match http::fetch(&spec.url, self.allow_remote_targets) {
            Ok(resp) => resp,
            Err(err) => {
                return SourceProbeResult {
                    ok: false,
                    http_status: None,
                    latency_ms: 0,
                    series_count: 0,
                    sample_metrics: Vec::new(),
                    truncated: false,
                    error: Some(err),
                };
            }
        };

        if !(200..300).contains(&response.status) {
            return SourceProbeResult {
                ok: false,
                http_status: Some(response.status),
                latency_ms: response.latency_ms,
                series_count: 0,
                sample_metrics: Vec::new(),
                truncated: false,
                error: Some(format!("HTTP {}", response.status)),
            };
        }

        let parsed = prometheus::parse(&response.body, &spec.include, spec.max_series as usize);
        let mut sample_metrics = Vec::new();
        for sample in &parsed.samples {
            if sample_metrics.last().map(String::as_str) != Some(&sample.name) {
                sample_metrics.push(sample.name.clone());
                if sample_metrics.len() >= MAX_SAMPLE_METRICS {
                    break;
                }
            }
        }

        SourceProbeResult {
            ok: true,
            http_status: Some(response.status),
            latency_ms: response.latency_ms,
            series_count: parsed.samples.len(),
            sample_metrics,
            truncated: parsed.truncated,
            error: None,
        }
    }
}

fn ensure_dir(dir: &Path) -> Result<(), String> {
    if !dir.exists() {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
            .map_err(|err| format!("could not create {}: {err}", dir.display()))?;
    } else {
        let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
    }
    Ok(())
}

fn load_one_file(
    filename: &str,
    path: &Path,
    allow_remote_targets: bool,
) -> Result<StoredSource, String> {
    let meta = fs::symlink_metadata(path).map_err(|err| format!("stat failed: {err}"))?;
    if meta.file_type().is_symlink() {
        return Err("symlinks are not allowed in sources.d".into());
    }
    if !meta.file_type().is_file() {
        return Err("not a regular file".into());
    }
    let stem = filename
        .strip_suffix(".toml")
        .ok_or_else(|| "file must end with .toml".to_owned())?;
    validate_source_id(stem)?;

    let bytes = fs::read(path).map_err(|err| format!("read failed: {err}"))?;
    let text =
        String::from_utf8(bytes.clone()).map_err(|_| "file is not valid UTF-8".to_owned())?;
    let body: SourceFileBody =
        toml::from_str(&text).map_err(|err| format!("invalid TOML: {err}"))?;
    let spec = SourceSpec::from_body(stem.to_owned(), body);
    validate_source(&spec, allow_remote_targets)?;
    Ok(StoredSource {
        spec,
        content_hash: content_hash(&bytes),
    })
}

fn validate_delete_target(target: &str) -> Result<String, String> {
    if target.is_empty()
        || target.contains('/')
        || target.contains('\\')
        || target.starts_with('.')
        || target.contains('\0')
    {
        return Err(format!("invalid source target '{target}'"));
    }
    if let Some(stem) = target.strip_suffix(".toml") {
        if stem.is_empty() {
            return Err(format!("invalid source target '{target}'"));
        }
        Ok(target.to_owned())
    } else {
        validate_source_id(target)?;
        Ok(format!("{target}.toml"))
    }
}

/// Deterministic 128-bit FNV-1a hex digest for optimistic concurrency checks without extra crates.
fn content_hash(bytes: &[u8]) -> String {
    let mut h1: u64 = 0xcbf2_9ce4_8422_2325;
    let mut h2: u64 = 0x8422_2325_cbf2_9ce4;
    for &b in bytes {
        h1 ^= u64::from(b);
        h1 = h1.wrapping_mul(0x0100_0000_01b3);
        h2 = h2.wrapping_mul(0x0100_0000_01b3);
        h2 ^= u64::from(b);
    }
    format!("{h1:016x}{h2:016x}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_spec(id: &str, name: &str) -> SourceSpec {
        SourceSpec {
            id: id.into(),
            name: name.into(),
            preset: Some("postgres".into()),
            url: "http://127.0.0.1:9187/metrics".into(),
            interval_secs: 5,
            enabled: true,
            include: vec!["pg_".into()],
            max_series: 100,
            widgets: Vec::new(),
        }
    }

    #[test]
    fn broken_file_is_isolated_from_healthy_sources_and_deletable() {
        let dir = tempfile::tempdir().unwrap();
        let store = SourceStore::open(dir.path().to_path_buf(), false, false);

        let hash = store
            .upsert(None, sample_spec("postgres", "Postgres"))
            .unwrap();
        fs::write(dir.path().join("broken.toml"), "name = [invalid").unwrap();
        fs::write(dir.path().join(".tmp.ignored.toml"), "ignored").unwrap();

        let list = store.list();
        assert_eq!(list.sources.len(), 1);
        assert_eq!(list.sources[0].spec.id, "postgres");
        assert_eq!(list.sources[0].content_hash, hash);
        assert_eq!(list.broken.len(), 1);
        assert_eq!(list.broken[0].filename, "broken.toml");

        let mode = fs::metadata(dir.path().join("postgres.toml"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);

        store.delete("broken.toml").unwrap();
        let after = store.list();
        assert_eq!(after.sources.len(), 1);
        assert!(after.broken.is_empty());
    }

    #[test]
    fn enforces_optimistic_hash_conflict_on_upsert() {
        let dir = tempfile::tempdir().unwrap();
        let store = SourceStore::open(dir.path().to_path_buf(), false, false);

        let hash = store.upsert(None, sample_spec("redis", "Redis")).unwrap();
        assert!(store.upsert(None, sample_spec("redis", "Redis 2")).is_err());
        assert!(
            store
                .upsert(Some("deadbeef"), sample_spec("redis", "Redis 2"))
                .is_err()
        );
        let new_hash = store
            .upsert(Some(&hash), sample_spec("redis", "Redis Primary"))
            .unwrap();
        assert_ne!(new_hash, hash);
        assert_eq!(store.list().sources[0].spec.name, "Redis Primary");
    }

    #[test]
    fn rejects_path_traversal_and_symlinks() {
        let dir = tempfile::tempdir().unwrap();
        let store = SourceStore::open(dir.path().to_path_buf(), false, false);

        assert!(store.upsert(None, sample_spec("../evil", "Evil")).is_err());
        assert!(store.delete("../outside.toml").is_err());
        assert!(store.delete(".hidden.toml").is_err());

        let outside = dir.path().join("outside");
        fs::write(
            &outside,
            "name = \"x\"\nurl = \"http://127.0.0.1:9/metrics\"\n",
        )
        .unwrap();
        std::os::unix::fs::symlink(&outside, dir.path().join("link.toml")).unwrap();
        let list = store.list();
        assert!(list.sources.is_empty());
        assert_eq!(list.broken.len(), 1);
        assert!(store.delete("link.toml").is_err());
    }
}
