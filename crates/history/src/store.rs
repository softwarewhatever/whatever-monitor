//! The files: one folder per kind of snapshot, split into segments so that old ones can be deleted.
//!
//! A segment is a sequence of records, each a [`HEADER_LEN`]-byte header followed by its payload.
//! Segments are only ever appended to, and never reused by a later run of the app. A crash can
//! therefore at worst cut the last record of a segment short, and reading stops there.

use std::{
    collections::{HashMap, VecDeque},
    fs::{self, DirBuilder, File, OpenOptions, TryLockError},
    io::{self, BufReader, Read, Write},
    os::unix::fs::{DirBuilderExt, FileExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use monitor_core::Timestamp;

use crate::{Limits, Stretch};

/// Payload length (4), checksum of the payload (4), version (2), time (8), all little-endian.
const HEADER_LEN: usize = 18;
const SEGMENT_AGE: Duration = Duration::from_secs(60 * 60);
const EXTENSION: &str = "rec";

pub(crate) struct Record {
    pub(crate) track: &'static str,
    pub(crate) version: u16,
    pub(crate) time: Timestamp,
    pub(crate) payload: Vec<u8>,
}

/// Where a record is.
#[derive(Clone)]
pub(crate) struct Entry {
    pub(crate) time: Timestamp,
    pub(crate) version: u16,
    file: Arc<File>,
    offset: u64,
    length: u32,
    checksum: u32,
}

impl Entry {
    /// The payload, or `None` if it is damaged.
    pub(crate) fn read(&self) -> Option<Vec<u8>> {
        let mut payload = vec![0; self.length as usize];
        self.file.read_exact_at(&mut payload, self.offset).ok()?;
        (checksum(&payload) == self.checksum).then_some(payload)
    }
}

struct Segment {
    path: PathBuf,
    file: Arc<File>,
    first: Timestamp,
    last: Timestamp,
    bytes: u64,
}

#[derive(Default)]
struct Track {
    segments: VecDeque<Segment>,
    /// In order of time.
    entries: Vec<Entry>,
    /// Whether the last segment was created by this run, and so may be appended to.
    writing: bool,
}

/// All recordings. The default one is empty and has no folder, for before it is opened.
#[derive(Default)]
pub(crate) struct Store {
    dir: PathBuf,
    limits: Limits,
    tracks: HashMap<String, Track>,
}

impl Store {
    /// The returned file holds the lock on `dir` for as long as it is open.
    pub(crate) fn open(dir: PathBuf, limits: Limits, now: Timestamp) -> io::Result<(Self, File)> {
        // Process names are nobody else's business.
        create_private_dir(&dir)?;
        let lock = File::create(dir.join("lock"))?;
        lock.try_lock().map_err(|error| match error {
            TryLockError::WouldBlock => io::Error::other("in use by another instance"),
            TryLockError::Error(error) => error,
        })?;

        let mut store = Self {
            dir,
            limits,
            tracks: HashMap::new(),
        };
        for entry in fs::read_dir(&store.dir)? {
            let entry = entry?;
            if !entry.file_type()?.is_dir() {
                continue;
            }
            if let Ok(name) = entry.file_name().into_string() {
                store.tracks.insert(name, Track::open(&entry.path())?);
            }
        }
        store.enforce_limits(now);
        Ok((store, lock))
    }

    pub(crate) fn start(&self) -> Option<Timestamp> {
        let firsts = self
            .tracks
            .values()
            .filter_map(|track| track.entries.first());
        firsts.map(|entry| entry.time).min()
    }

    /// The record in force at `time` and those up to `lookback` before it, or nothing if that
    /// record is older than `max_age`.
    pub(crate) fn entries(
        &self,
        track: &str,
        time: Timestamp,
        max_age: Duration,
        lookback: Duration,
    ) -> Vec<Entry> {
        let Some(track) = self.tracks.get(track) else {
            return Vec::new();
        };
        let end = track.entries.partition_point(|entry| entry.time <= time);
        let past = &track.entries[..end];
        let Some(last) = past.last().filter(|last| time.since(last.time) <= max_age) else {
            return Vec::new();
        };
        let from = last.time.before(lookback);
        let start = past.partition_point(|entry| entry.time < from);
        // With no lookback, records sharing a millisecond would all match.
        let start = if lookback.is_zero() { end - 1 } else { start };
        past[start..].to_vec()
    }

    /// The stretches between `from` and `to` in which the track has a record in force, where each
    /// record is for `max_age`. In order.
    pub(crate) fn stretches(
        &self,
        track: &str,
        from: Timestamp,
        to: Timestamp,
        max_age: Duration,
    ) -> Vec<Stretch> {
        let Some(track) = self.tracks.get(track) else {
            return Vec::new();
        };
        let entries = track.between(from.before(max_age), to);
        merge(entries.iter().map(|entry| Stretch {
            from: entry.time.max(from),
            to: entry.time.after(max_age).min(to),
        }))
    }

    /// The records between `from` and `to` by which multiple of `every` they follow, and at most
    /// `most` of each, evenly spread.
    pub(crate) fn samples(
        &self,
        track: &str,
        from: Timestamp,
        to: Timestamp,
        every: Duration,
        most: usize,
    ) -> Vec<(Timestamp, Vec<Entry>)> {
        let Some(track) = self.tracks.get(track) else {
            return Vec::new();
        };
        let every = (every.as_millis() as u64).max(1);
        let slot = |entry: &Entry| entry.time.0 / every;
        let slots = track
            .between(from, to)
            .chunk_by(|a, b| slot(a) == slot(b))
            .map(|entries| {
                let spread = entries.iter().step_by(entries.len().div_ceil(most.max(1)));
                (
                    Timestamp(slot(&entries[0]) * every),
                    spread.cloned().collect(),
                )
            });
        slots.collect()
    }

    pub(crate) fn append(&mut self, record: Record) -> io::Result<()> {
        let time = record.time;
        if !self.tracks.contains_key(record.track) {
            self.tracks
                .insert(record.track.to_owned(), Track::default());
        }
        let track = self.tracks.get_mut(record.track).expect("just inserted");
        track.append(&self.dir.join(record.track), record)?;
        self.enforce_limits(time);
        Ok(())
    }

    /// Deletes whole segments, oldest first, but never one being written.
    fn enforce_limits(&mut self, now: Timestamp) {
        let expired = now.before(self.limits.age);
        loop {
            let bytes: u64 = self.tracks.values().map(Track::bytes).sum();
            let deletable = self
                .tracks
                .values_mut()
                .filter(|track| track.segments.len() > usize::from(track.writing));
            let Some(track) = deletable.min_by_key(|track| track.segments[0].last) else {
                return;
            };
            if track.segments[0].last >= expired && bytes <= self.limits.bytes {
                return;
            }
            track.delete_oldest();
        }
    }
}

impl Track {
    fn open(dir: &Path) -> io::Result<Self> {
        let mut paths: Vec<PathBuf> = fs::read_dir(dir)?
            .filter_map(|entry| Some(entry.ok()?.path()))
            .filter(|path| {
                path.extension()
                    .is_some_and(|extension| extension == EXTENSION)
            })
            .collect();
        paths.sort();

        let mut track = Self::default();
        for path in paths {
            let file = Arc::new(File::open(&path)?);
            let entries = scan(&file)?;
            let times = || entries.iter().map(|entry| entry.time);
            track.segments.push_back(Segment {
                bytes: file.metadata()?.len(),
                // An empty segment counts as the oldest, and goes first.
                first: times().min().unwrap_or(Timestamp(0)),
                last: times().max().unwrap_or(Timestamp(0)),
                path,
                file: file.clone(),
            });
            track.entries.extend(entries);
        }
        track.entries.sort_by_key(|entry| entry.time);
        Ok(track)
    }

    /// The entries from `from` up to and including `to`.
    fn between(&self, from: Timestamp, to: Timestamp) -> &[Entry] {
        let start = self.entries.partition_point(|entry| entry.time < from);
        let end = self.entries.partition_point(|entry| entry.time <= to);
        &self.entries[start..end.max(start)]
    }

    fn bytes(&self) -> u64 {
        self.segments.iter().map(|segment| segment.bytes).sum()
    }

    fn append(&mut self, dir: &Path, record: Record) -> io::Result<()> {
        let current = self.segments.back();
        let has_room = current.is_some_and(|segment| {
            // The second check is for a clock that was set back.
            record.time.since(segment.first) < SEGMENT_AGE && record.time >= segment.first
        });
        if !self.writing || !has_room {
            self.segments.push_back(Segment::create(dir, record.time)?);
            self.writing = true;
        }
        let segment = self.segments.back_mut().expect("just made sure of it");

        let length = record.payload.len() as u32;
        let checksum = checksum(&record.payload);
        let mut bytes = Vec::with_capacity(HEADER_LEN + record.payload.len());
        bytes.extend(length.to_le_bytes());
        bytes.extend(checksum.to_le_bytes());
        bytes.extend(record.version.to_le_bytes());
        bytes.extend(record.time.0.to_le_bytes());
        bytes.extend(&record.payload);
        if let Err(error) = (&*segment.file).write_all(&bytes) {
            // Part of it may have been written, so nothing can follow in this segment.
            self.writing = false;
            return Err(error);
        }

        let entry = Entry {
            time: record.time,
            version: record.version,
            file: segment.file.clone(),
            offset: segment.bytes + HEADER_LEN as u64,
            length,
            checksum,
        };
        segment.bytes += bytes.len() as u64;
        segment.last = segment.last.max(record.time);
        // At the end, unless the clock was set back.
        let position = self
            .entries
            .partition_point(|other| other.time <= entry.time);
        self.entries.insert(position, entry);
        Ok(())
    }

    fn delete_oldest(&mut self) {
        let Some(segment) = self.segments.pop_front() else {
            return;
        };
        self.entries
            .retain(|entry| !Arc::ptr_eq(&entry.file, &segment.file));
        if let Err(error) = fs::remove_file(&segment.path) {
            log::warn!("could not delete {}: {error}", segment.path.display());
        }
    }
}

impl Segment {
    fn create(dir: &Path, time: Timestamp) -> io::Result<Self> {
        create_private_dir(dir)?;
        // Zero-padded, so that names sort by time. The suffix is for a clock that was set back.
        let candidates = (0..).map(|n| dir.join(format!("{:016}-{n}.{EXTENSION}", time.0)));
        for path in candidates {
            let mut options = OpenOptions::new();
            options.read(true).append(true).create_new(true).mode(0o600);
            match options.open(&path) {
                Ok(file) => {
                    return Ok(Self {
                        path,
                        file: Arc::new(file),
                        first: time,
                        last: time,
                        bytes: 0,
                    });
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
        }
        unreachable!("the candidates never end")
    }
}

/// Joins stretches that touch or overlap. They must be in order of when they start.
pub(crate) fn merge(stretches: impl IntoIterator<Item = Stretch>) -> Vec<Stretch> {
    let mut merged: Vec<Stretch> = Vec::new();
    for stretch in stretches {
        match merged.last_mut() {
            Some(last) if stretch.from <= last.to => last.to = last.to.max(stretch.to),
            _ => merged.push(stretch),
        }
    }
    merged
}

/// Finds the records of a segment, without reading their payloads.
fn scan(file: &Arc<File>) -> io::Result<Vec<Entry>> {
    let size = file.metadata()?.len();
    let mut reader = BufReader::new(&**file);
    let mut entries = Vec::new();
    let mut offset = 0;
    while offset + HEADER_LEN as u64 <= size {
        let mut header = [0; HEADER_LEN];
        reader.read_exact(&mut header)?;
        let (length, rest) = header.split_first_chunk().expect("the header has 18 bytes");
        let (checksum, rest) = rest.split_first_chunk().expect("14 left");
        let (version, rest) = rest.split_first_chunk().expect("10 left");
        let (time, _) = rest.split_first_chunk().expect("8 left");
        let length = u32::from_le_bytes(*length);
        offset += HEADER_LEN as u64;
        if offset + u64::from(length) > size {
            break;
        }
        entries.push(Entry {
            time: Timestamp(u64::from_le_bytes(*time)),
            version: u16::from_le_bytes(*version),
            file: file.clone(),
            offset,
            length,
            checksum: u32::from_le_bytes(*checksum),
        });
        offset += u64::from(length);
        reader.seek_relative(length.into())?;
    }
    Ok(entries)
}

fn create_private_dir(dir: &Path) -> io::Result<()> {
    DirBuilder::new().recursive(true).mode(0o700).create(dir)
}

/// 32-bit FNV-1a: enough to notice damage.
fn checksum(bytes: &[u8]) -> u32 {
    bytes.iter().fold(0x811c_9dc5, |hash, &byte| {
        (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193)
    })
}
