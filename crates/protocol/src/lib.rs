//! Versioned binary wire protocol between the desktop app and `whatever-monitor-agent`.

use std::{
    fmt,
    io::{self, Read, Write},
};

use monitor_core::{
    BrokenSourceFile, Control, ControlFailure, Decoder, Encoder, FailureCause, LongCharts,
    ProcessAction, Reach, Recordable, SourceProbeResult, SourceSpec, SourceWidget, SourcesList,
    StoredSource, Timestamp, WidgetKind, WidgetWidth,
};

/// Written by both sides before the first frame so stray shell noise fails fast.
pub const MAGIC: [u8; 4] = *b"WM01";

/// Handshake protocol version. Bumped to v4 to include declarative dashboard `widgets` on `SourceSpec`.
pub const PROTOCOL_VERSION: u16 = 4;

/// Upper bound on a single frame payload to guard against corrupt length prefixes.
pub const MAX_FRAME_LEN: usize = 16 * 1024 * 1024;

const CLIENT_HELLO: u8 = 1;
const CLIENT_SUBSCRIBE: u8 = 2;
const CLIENT_UNSUBSCRIBE: u8 = 3;
const CLIENT_SURVEY: u8 = 4;
const CLIENT_RESTORE_MOMENT: u8 = 5;
const CLIENT_LIST_SOURCES: u8 = 6;
const CLIENT_UPSERT_SOURCE: u8 = 7;
const CLIENT_DELETE_SOURCE: u8 = 8;
const CLIENT_TEST_SOURCE: u8 = 9;
/// These two are only for the agent that comes with the app and runs next to it, so they did not
/// need another protocol version.
const CLIENT_SET_RECORDING: u8 = 10;
const CLIENT_CONTROL: u8 = 11;
/// Only for an agent that says [`CHARTS_FEATURE`].
const CLIENT_CHARTS: u8 = 12;

const AGENT_WELCOME: u8 = 1;
const AGENT_SNAPSHOT: u8 = 2;
const AGENT_ERROR: u8 = 3;
const AGENT_SURVEY_RESPONSE: u8 = 4;
const AGENT_MOMENT_RESPONSE: u8 = 5;
const AGENT_SOURCES_LIST_RESPONSE: u8 = 6;
const AGENT_UPSERT_SOURCE_RESPONSE: u8 = 7;
const AGENT_DELETE_SOURCE_RESPONSE: u8 = 8;
const AGENT_TEST_SOURCE_RESPONSE: u8 = 9;
const AGENT_CONTROL_RESPONSE: u8 = 10;
const AGENT_CHARTS_RESPONSE: u8 = 11;

/// Among the tracks of an agent, says that it answers [`ClientMessage::Charts`]. An older one would
/// end the connection instead. As apps ignore tracks that they do not know, neither side needed
/// another protocol version.
pub const CHARTS_FEATURE: &str = "+charts";

#[derive(Debug)]
pub enum ProtocolError {
    Io(io::Error),
    InvalidMagic([u8; 4]),
    FrameTooLarge(usize),
    MalformedFrame,
    UnexpectedMessage,
    VersionMismatch { local: u16, remote: u16 },
}

impl fmt::Display for ProtocolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(f, "I/O error: {error}"),
            Self::InvalidMagic(bytes) => {
                write!(
                    f,
                    "unexpected stream header {:?} (stray output on stdout?)",
                    String::from_utf8_lossy(bytes)
                )
            }
            Self::FrameTooLarge(len) => write!(f, "frame too large ({len} bytes)"),
            Self::MalformedFrame => write!(f, "malformed protocol frame"),
            Self::UnexpectedMessage => write!(f, "unexpected protocol message"),
            Self::VersionMismatch { local, remote } => write!(
                f,
                "protocol version mismatch (app v{local}, agent v{remote})"
            ),
        }
    }
}

impl std::error::Error for ProtocolError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            _ => None,
        }
    }
}

impl From<io::Error> for ProtocolError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawRecord {
    pub timestamp: Timestamp,
    pub version: u16,
    pub payload: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrackRecords {
    pub track: String,
    pub entries: Vec<RawRecord>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClientMessage {
    Hello {
        version: u16,
    },
    Subscribe {
        track: String,
    },
    Unsubscribe {
        track: String,
    },
    Survey {
        request_id: u64,
        from: Timestamp,
        to: Timestamp,
        levels_every_ms: Option<u64>,
    },
    RestoreMoment {
        request_id: u64,
        moment: Timestamp,
    },
    ListSources {
        request_id: u64,
    },
    UpsertSource {
        request_id: u64,
        expected_hash: Option<String>,
        source: SourceSpec,
    },
    DeleteSource {
        request_id: u64,
        target: String,
    },
    TestSource {
        request_id: u64,
        source: SourceSpec,
    },
    /// Whether to record history. An agent that is not of this app ignores it.
    SetRecording {
        on: bool,
    },
    /// An agent that is read-only refuses it.
    Control {
        request_id: u64,
        control: Control,
    },
    /// Asks what charts are made of that end at `to`, with samples of this many milliseconds. Send it
    /// only to an agent that says [`CHARTS_FEATURE`].
    Charts {
        request_id: u64,
        tracks: Vec<String>,
        to: Timestamp,
        slot_ms: u64,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum AgentMessage {
    Welcome {
        version: u16,
        tracks: Vec<String>,
        read_only: bool,
        history_start: Option<Timestamp>,
        can_configure_sources: bool,
    },
    Snapshot {
        track: String,
        version: u16,
        timestamp: Timestamp,
        payload: Vec<u8>,
    },
    SurveyResponse {
        request_id: u64,
        history_start: Option<Timestamp>,
        made: Timestamp,
        recorded: Vec<(Timestamp, Timestamp)>,
        levels: Vec<(Timestamp, f32)>,
    },
    MomentResponse {
        request_id: u64,
        records: Vec<TrackRecords>,
    },
    SourcesListResponse {
        request_id: u64,
        list: SourcesList,
    },
    UpsertSourceResponse {
        request_id: u64,
        result: Result<String, String>,
    },
    DeleteSourceResponse {
        request_id: u64,
        result: Result<(), String>,
    },
    TestSourceResponse {
        request_id: u64,
        result: SourceProbeResult,
    },
    ControlResponse {
        request_id: u64,
        result: Result<(), ControlFailure>,
    },
    ChartsResponse {
        request_id: u64,
        /// By their track.
        charts: Vec<(String, LongCharts)>,
    },
    Error {
        message: String,
    },
}

/// Sequential binary writer supporting varints, raw byte slices, strings, and `f32`.
#[derive(Default)]
struct FrameWriter(Vec<u8>);

impl FrameWriter {
    fn into_bytes(self) -> Vec<u8> {
        self.0
    }

    fn u8(&mut self, value: u8) {
        self.0.push(value);
    }

    fn u64(&mut self, mut value: u64) {
        while value >= 0x80 {
            self.0.push(value as u8 | 0x80);
            value >>= 7;
        }
        self.0.push(value as u8);
    }

    fn u16(&mut self, value: u16) {
        self.u64(u64::from(value));
    }

    fn f32(&mut self, value: f32) {
        self.0.extend_from_slice(&value.to_le_bytes());
    }

    fn flag(&mut self, value: bool) {
        self.u8(value.into());
    }

    fn timestamp(&mut self, value: Timestamp) {
        self.u64(value.0);
    }

    fn bytes(&mut self, data: &[u8]) {
        self.u64(data.len() as u64);
        self.0.extend_from_slice(data);
    }

    fn text(&mut self, value: &str) {
        self.bytes(value.as_bytes());
    }

    fn u32(&mut self, value: u32) {
        self.u64(u64::from(value));
    }

    fn source_spec(&mut self, spec: &SourceSpec) {
        self.text(&spec.id);
        self.text(&spec.name);
        self.option(spec.preset.as_deref(), FrameWriter::text);
        self.text(&spec.url);
        self.u32(spec.interval_secs);
        self.flag(spec.enabled);
        self.list(&spec.include, |w, prefix| w.text(prefix));
        self.u32(spec.max_series);
        self.list(&spec.widgets, |w, widget| {
            w.text(&widget.title);
            w.u8(match widget.kind {
                WidgetKind::Status => 0,
                WidgetKind::Stat => 1,
                WidgetKind::Breakdown => 2,
                WidgetKind::Chart => 3,
            });
            w.list(&widget.metrics, |w, m| w.text(m));
            w.option(widget.unit.as_deref(), FrameWriter::text);
            w.u8(match widget.width {
                WidgetWidth::Half => 0,
                WidgetWidth::Full => 1,
            });
        });
    }

    fn action(&mut self, action: ProcessAction) {
        self.u8(match action {
            ProcessAction::End => 0,
            ProcessAction::Kill => 1,
            ProcessAction::Pause => 2,
            ProcessAction::Resume => 3,
        });
    }

    fn control(&mut self, control: &Control) {
        match control {
            Control::Process {
                pid,
                start_time,
                reach,
                action,
            } => {
                self.u8(0);
                self.u32(*pid);
                self.u64(*start_time);
                self.flag(*reach == Reach::Tree);
                self.action(*action);
            }
            Control::App { processes, action } => {
                self.u8(1);
                self.list(processes, |w, (pid, start_time)| {
                    w.u32(*pid);
                    w.u64(*start_time);
                });
                self.action(*action);
            }
            Control::StartContainer(id) => {
                self.u8(2);
                self.text(id);
            }
            Control::ResumeContainer(id) => {
                self.u8(3);
                self.text(id);
            }
            Control::StopContainers(ids) => {
                self.u8(4);
                self.list(ids, |w, id| w.text(id));
            }
            Control::RunImage(reference) => {
                self.u8(5);
                self.text(reference);
            }
        }
    }

    fn control_failure(&mut self, failure: &ControlFailure) {
        self.u64(failure.failed as u64);
        self.u64(failure.total as u64);
        match &failure.cause {
            FailureCause::Missing => self.u8(0),
            FailureCause::Denied => self.u8(1),
            FailureCause::Malformed => self.u8(2),
            FailureCause::Unsupported => self.u8(3),
            FailureCause::Other(message) => {
                self.u8(4);
                self.text(message);
            }
        }
    }

    fn result<T, E>(
        &mut self,
        result: &Result<T, E>,
        encode_ok: impl FnOnce(&mut Self, &T),
        encode_err: impl FnOnce(&mut Self, &E),
    ) {
        match result {
            Ok(value) => {
                self.flag(true);
                encode_ok(self, value);
            }
            Err(error) => {
                self.flag(false);
                encode_err(self, error);
            }
        }
    }

    fn option<T>(&mut self, value: Option<T>, encode: impl FnOnce(&mut Self, T)) {
        self.flag(value.is_some());
        if let Some(value) = value {
            encode(self, value);
        }
    }

    fn list<T>(&mut self, values: &[T], mut encode: impl FnMut(&mut Self, &T)) {
        self.u64(values.len() as u64);
        for value in values {
            encode(self, value);
        }
    }
}

/// Sequential binary reader matching [`FrameWriter`].
struct FrameReader<'a>(&'a [u8]);

impl<'a> FrameReader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self(bytes)
    }

    fn u8(&mut self) -> Result<u8, ProtocolError> {
        let (&byte, rest) = self.0.split_first().ok_or(ProtocolError::MalformedFrame)?;
        self.0 = rest;
        Ok(byte)
    }

    fn u64(&mut self) -> Result<u64, ProtocolError> {
        let mut value = 0;
        for shift in (0..64).step_by(7) {
            let byte = self.u8()?;
            value |= u64::from(byte & 0x7f) << shift;
            if byte & 0x80 == 0 {
                return Ok(value);
            }
        }
        Err(ProtocolError::MalformedFrame)
    }

    fn u16(&mut self) -> Result<u16, ProtocolError> {
        u16::try_from(self.u64()?).map_err(|_| ProtocolError::MalformedFrame)
    }

    fn u32(&mut self) -> Result<u32, ProtocolError> {
        u32::try_from(self.u64()?).map_err(|_| ProtocolError::MalformedFrame)
    }

    fn source_spec(&mut self) -> Result<SourceSpec, ProtocolError> {
        Ok(SourceSpec {
            id: self.text()?,
            name: self.text()?,
            preset: self.option(FrameReader::text)?,
            url: self.text()?,
            interval_secs: self.u32()?,
            enabled: self.flag()?,
            include: self.list(FrameReader::text)?,
            max_series: self.u32()?,
            widgets: self.list(|r| {
                let title = r.text()?;
                let kind = match r.u8()? {
                    0 => WidgetKind::Status,
                    1 => WidgetKind::Stat,
                    2 => WidgetKind::Breakdown,
                    3 => WidgetKind::Chart,
                    _ => return Err(ProtocolError::MalformedFrame),
                };
                let metrics = r.list(FrameReader::text)?;
                let unit = r.option(FrameReader::text)?;
                let width = match r.u8()? {
                    0 => WidgetWidth::Half,
                    1 => WidgetWidth::Full,
                    _ => return Err(ProtocolError::MalformedFrame),
                };
                Ok(SourceWidget {
                    title,
                    kind,
                    metrics,
                    unit,
                    width,
                })
            })?,
        })
    }

    fn action(&mut self) -> Result<ProcessAction, ProtocolError> {
        Ok(match self.u8()? {
            0 => ProcessAction::End,
            1 => ProcessAction::Kill,
            2 => ProcessAction::Pause,
            3 => ProcessAction::Resume,
            _ => return Err(ProtocolError::MalformedFrame),
        })
    }

    fn control(&mut self) -> Result<Control, ProtocolError> {
        let shared = |r: &mut Self| Ok(r.text()?.into());
        Ok(match self.u8()? {
            0 => Control::Process {
                pid: self.u32()?,
                start_time: self.u64()?,
                reach: match self.flag()? {
                    true => Reach::Tree,
                    false => Reach::Process,
                },
                action: self.action()?,
            },
            1 => Control::App {
                processes: self.list(|r| Ok((r.u32()?, r.u64()?)))?,
                action: self.action()?,
            },
            2 => Control::StartContainer(shared(self)?),
            3 => Control::ResumeContainer(shared(self)?),
            4 => Control::StopContainers(self.list(shared)?),
            5 => Control::RunImage(shared(self)?),
            _ => return Err(ProtocolError::MalformedFrame),
        })
    }

    fn control_failure(&mut self) -> Result<ControlFailure, ProtocolError> {
        let mut count = || usize::try_from(self.u64()?).map_err(|_| ProtocolError::MalformedFrame);
        Ok(ControlFailure {
            failed: count()?,
            total: count()?,
            cause: match self.u8()? {
                0 => FailureCause::Missing,
                1 => FailureCause::Denied,
                2 => FailureCause::Malformed,
                3 => FailureCause::Unsupported,
                4 => FailureCause::Other(self.text()?),
                _ => return Err(ProtocolError::MalformedFrame),
            },
        })
    }

    fn result<T, E>(
        &mut self,
        decode_ok: impl FnOnce(&mut Self) -> Result<T, ProtocolError>,
        decode_err: impl FnOnce(&mut Self) -> Result<E, ProtocolError>,
    ) -> Result<Result<T, E>, ProtocolError> {
        if self.flag()? {
            Ok(Ok(decode_ok(self)?))
        } else {
            Ok(Err(decode_err(self)?))
        }
    }

    fn f32(&mut self) -> Result<f32, ProtocolError> {
        let (bytes, rest) = self
            .0
            .split_first_chunk::<4>()
            .ok_or(ProtocolError::MalformedFrame)?;
        self.0 = rest;
        Ok(f32::from_le_bytes(*bytes))
    }

    fn flag(&mut self) -> Result<bool, ProtocolError> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(ProtocolError::MalformedFrame),
        }
    }

    fn timestamp(&mut self) -> Result<Timestamp, ProtocolError> {
        Ok(Timestamp(self.u64()?))
    }

    fn bytes(&mut self) -> Result<&'a [u8], ProtocolError> {
        let len = usize::try_from(self.u64()?).map_err(|_| ProtocolError::MalformedFrame)?;
        let (slice, rest) = self
            .0
            .split_at_checked(len)
            .ok_or(ProtocolError::MalformedFrame)?;
        self.0 = rest;
        Ok(slice)
    }

    fn text(&mut self) -> Result<String, ProtocolError> {
        let bytes = self.bytes()?;
        str::from_utf8(bytes)
            .map(str::to_owned)
            .map_err(|_| ProtocolError::MalformedFrame)
    }

    fn option<T>(
        &mut self,
        decode: impl FnOnce(&mut Self) -> Result<T, ProtocolError>,
    ) -> Result<Option<T>, ProtocolError> {
        if self.flag()? {
            Ok(Some(decode(self)?))
        } else {
            Ok(None)
        }
    }

    fn list<T>(
        &mut self,
        mut decode: impl FnMut(&mut Self) -> Result<T, ProtocolError>,
    ) -> Result<Vec<T>, ProtocolError> {
        let len = usize::try_from(self.u64()?).map_err(|_| ProtocolError::MalformedFrame)?;
        let mut items = Vec::with_capacity(len.min(self.0.len()));
        for _ in 0..len {
            items.push(decode(self)?);
        }
        Ok(items)
    }
}

pub fn write_magic(out: &mut impl Write) -> Result<(), ProtocolError> {
    out.write_all(&MAGIC)?;
    out.flush()?;
    Ok(())
}

pub fn read_magic(input: &mut impl Read) -> Result<(), ProtocolError> {
    let mut magic = [0u8; 4];
    input.read_exact(&mut magic)?;
    if magic != MAGIC {
        return Err(ProtocolError::InvalidMagic(magic));
    }
    Ok(())
}

pub fn write_client_message(
    out: &mut impl Write,
    message: &ClientMessage,
) -> Result<(), ProtocolError> {
    let mut w = FrameWriter::default();
    match message {
        ClientMessage::Hello { version } => {
            w.u8(CLIENT_HELLO);
            w.u16(*version);
        }
        ClientMessage::Subscribe { track } => {
            w.u8(CLIENT_SUBSCRIBE);
            w.text(track);
        }
        ClientMessage::Unsubscribe { track } => {
            w.u8(CLIENT_UNSUBSCRIBE);
            w.text(track);
        }
        ClientMessage::Survey {
            request_id,
            from,
            to,
            levels_every_ms,
        } => {
            w.u8(CLIENT_SURVEY);
            w.u64(*request_id);
            w.timestamp(*from);
            w.timestamp(*to);
            w.option(*levels_every_ms, FrameWriter::u64);
        }
        ClientMessage::RestoreMoment { request_id, moment } => {
            w.u8(CLIENT_RESTORE_MOMENT);
            w.u64(*request_id);
            w.timestamp(*moment);
        }
        ClientMessage::ListSources { request_id } => {
            w.u8(CLIENT_LIST_SOURCES);
            w.u64(*request_id);
        }
        ClientMessage::UpsertSource {
            request_id,
            expected_hash,
            source,
        } => {
            w.u8(CLIENT_UPSERT_SOURCE);
            w.u64(*request_id);
            w.option(expected_hash.as_deref(), FrameWriter::text);
            w.source_spec(source);
        }
        ClientMessage::DeleteSource { request_id, target } => {
            w.u8(CLIENT_DELETE_SOURCE);
            w.u64(*request_id);
            w.text(target);
        }
        ClientMessage::TestSource { request_id, source } => {
            w.u8(CLIENT_TEST_SOURCE);
            w.u64(*request_id);
            w.source_spec(source);
        }
        ClientMessage::SetRecording { on } => {
            w.u8(CLIENT_SET_RECORDING);
            w.flag(*on);
        }
        ClientMessage::Control {
            request_id,
            control,
        } => {
            w.u8(CLIENT_CONTROL);
            w.u64(*request_id);
            w.control(control);
        }
        ClientMessage::Charts {
            request_id,
            tracks,
            to,
            slot_ms,
        } => {
            w.u8(CLIENT_CHARTS);
            w.u64(*request_id);
            w.list(tracks, |w, track| w.text(track));
            w.timestamp(*to);
            w.u64(*slot_ms);
        }
    }
    write_frame(out, &w.into_bytes())
}

/// Returns `Ok(None)` on clean EOF at a frame boundary.
pub fn read_client_message(input: &mut impl Read) -> Result<Option<ClientMessage>, ProtocolError> {
    let Some(bytes) = read_frame(input)? else {
        return Ok(None);
    };
    let mut r = FrameReader::new(&bytes);
    let message = match r.u8()? {
        CLIENT_HELLO => ClientMessage::Hello { version: r.u16()? },
        CLIENT_SUBSCRIBE => ClientMessage::Subscribe { track: r.text()? },
        CLIENT_UNSUBSCRIBE => ClientMessage::Unsubscribe { track: r.text()? },
        CLIENT_SURVEY => ClientMessage::Survey {
            request_id: r.u64()?,
            from: r.timestamp()?,
            to: r.timestamp()?,
            levels_every_ms: r.option(FrameReader::u64)?,
        },
        CLIENT_RESTORE_MOMENT => ClientMessage::RestoreMoment {
            request_id: r.u64()?,
            moment: r.timestamp()?,
        },
        CLIENT_LIST_SOURCES => ClientMessage::ListSources {
            request_id: r.u64()?,
        },
        CLIENT_UPSERT_SOURCE => ClientMessage::UpsertSource {
            request_id: r.u64()?,
            expected_hash: r.option(FrameReader::text)?,
            source: r.source_spec()?,
        },
        CLIENT_DELETE_SOURCE => ClientMessage::DeleteSource {
            request_id: r.u64()?,
            target: r.text()?,
        },
        CLIENT_TEST_SOURCE => ClientMessage::TestSource {
            request_id: r.u64()?,
            source: r.source_spec()?,
        },
        CLIENT_SET_RECORDING => ClientMessage::SetRecording { on: r.flag()? },
        CLIENT_CONTROL => ClientMessage::Control {
            request_id: r.u64()?,
            control: r.control()?,
        },
        CLIENT_CHARTS => ClientMessage::Charts {
            request_id: r.u64()?,
            tracks: r.list(FrameReader::text)?,
            to: r.timestamp()?,
            slot_ms: r.u64()?,
        },
        _ => return Err(ProtocolError::MalformedFrame),
    };
    Ok(Some(message))
}

pub fn write_agent_message(
    out: &mut impl Write,
    message: &AgentMessage,
) -> Result<(), ProtocolError> {
    let mut w = FrameWriter::default();
    match message {
        AgentMessage::Welcome {
            version,
            tracks,
            read_only,
            history_start,
            can_configure_sources,
        } => {
            w.u8(AGENT_WELCOME);
            w.u16(*version);
            w.list(tracks, |w, track| w.text(track));
            w.flag(*read_only);
            w.option(*history_start, FrameWriter::timestamp);
            w.flag(*can_configure_sources);
        }
        AgentMessage::Snapshot {
            track,
            version,
            timestamp,
            payload,
        } => {
            w.u8(AGENT_SNAPSHOT);
            w.text(track);
            w.u16(*version);
            w.timestamp(*timestamp);
            w.bytes(payload);
        }
        AgentMessage::SurveyResponse {
            request_id,
            history_start,
            made,
            recorded,
            levels,
        } => {
            w.u8(AGENT_SURVEY_RESPONSE);
            w.u64(*request_id);
            w.option(*history_start, FrameWriter::timestamp);
            w.timestamp(*made);
            w.list(recorded, |w, (from, to)| {
                w.timestamp(*from);
                w.timestamp(*to);
            });
            w.list(levels, |w, (start, level)| {
                w.timestamp(*start);
                w.f32(*level);
            });
        }
        AgentMessage::MomentResponse {
            request_id,
            records,
        } => {
            w.u8(AGENT_MOMENT_RESPONSE);
            w.u64(*request_id);
            w.list(records, |w, track| {
                w.text(&track.track);
                w.list(&track.entries, |w, entry| {
                    w.timestamp(entry.timestamp);
                    w.u16(entry.version);
                    w.bytes(&entry.payload);
                });
            });
        }
        AgentMessage::SourcesListResponse { request_id, list } => {
            w.u8(AGENT_SOURCES_LIST_RESPONSE);
            w.u64(*request_id);
            w.list(&list.sources, |w, stored| {
                w.source_spec(&stored.spec);
                w.text(&stored.content_hash);
            });
            w.list(&list.broken, |w, broken| {
                w.text(&broken.filename);
                w.text(&broken.error);
            });
        }
        AgentMessage::UpsertSourceResponse { request_id, result } => {
            w.u8(AGENT_UPSERT_SOURCE_RESPONSE);
            w.u64(*request_id);
            w.result(result, |w, hash| w.text(hash), |w, err| w.text(err));
        }
        AgentMessage::DeleteSourceResponse { request_id, result } => {
            w.u8(AGENT_DELETE_SOURCE_RESPONSE);
            w.u64(*request_id);
            w.result(result, |_, _| {}, |w, err| w.text(err));
        }
        AgentMessage::TestSourceResponse { request_id, result } => {
            w.u8(AGENT_TEST_SOURCE_RESPONSE);
            w.u64(*request_id);
            w.flag(result.ok);
            w.option(result.http_status, FrameWriter::u16);
            w.u32(result.latency_ms);
            w.u64(result.series_count as u64);
            w.list(&result.sample_metrics, |w, m| w.text(m));
            w.flag(result.truncated);
            w.option(result.error.as_deref(), FrameWriter::text);
        }
        AgentMessage::ControlResponse { request_id, result } => {
            w.u8(AGENT_CONTROL_RESPONSE);
            w.u64(*request_id);
            w.result(result, |_, _| {}, FrameWriter::control_failure);
        }
        AgentMessage::ChartsResponse { request_id, charts } => {
            w.u8(AGENT_CHARTS_RESPONSE);
            w.u64(*request_id);
            w.list(charts, |w, (track, charts)| {
                w.text(track);
                let mut encoded = Encoder::default();
                charts.encode(&mut encoded);
                w.bytes(&encoded.into_bytes());
            });
        }
        AgentMessage::Error { message } => {
            w.u8(AGENT_ERROR);
            w.text(message);
        }
    }
    write_frame(out, &w.into_bytes())
}

/// Returns `Ok(None)` on clean EOF at a frame boundary.
pub fn read_agent_message(input: &mut impl Read) -> Result<Option<AgentMessage>, ProtocolError> {
    let Some(bytes) = read_frame(input)? else {
        return Ok(None);
    };
    let mut r = FrameReader::new(&bytes);
    let message = match r.u8()? {
        AGENT_WELCOME => {
            let version = r.u16()?;
            let tracks = r.list(FrameReader::text)?;
            let read_only = r.flag()?;
            // Protocol v1 Welcome frames ended after `read_only` with no `history_start`.
            let history_start = if version >= 2 {
                r.option(FrameReader::timestamp)?
            } else {
                None
            };
            // Protocol v2 Welcome frames ended after `history_start` with no source capability flag.
            let can_configure_sources = if version >= 3 { r.flag()? } else { false };
            AgentMessage::Welcome {
                version,
                tracks,
                read_only,
                history_start,
                can_configure_sources,
            }
        }
        AGENT_SNAPSHOT => AgentMessage::Snapshot {
            track: r.text()?,
            version: r.u16()?,
            timestamp: r.timestamp()?,
            payload: r.bytes()?.to_vec(),
        },
        AGENT_SURVEY_RESPONSE => AgentMessage::SurveyResponse {
            request_id: r.u64()?,
            history_start: r.option(FrameReader::timestamp)?,
            made: r.timestamp()?,
            recorded: r.list(|r| Ok((r.timestamp()?, r.timestamp()?)))?,
            levels: r.list(|r| Ok((r.timestamp()?, r.f32()?)))?,
        },
        AGENT_MOMENT_RESPONSE => AgentMessage::MomentResponse {
            request_id: r.u64()?,
            records: r.list(|r| {
                Ok(TrackRecords {
                    track: r.text()?,
                    entries: r.list(|r| {
                        Ok(RawRecord {
                            timestamp: r.timestamp()?,
                            version: r.u16()?,
                            payload: r.bytes()?.to_vec(),
                        })
                    })?,
                })
            })?,
        },
        AGENT_SOURCES_LIST_RESPONSE => AgentMessage::SourcesListResponse {
            request_id: r.u64()?,
            list: SourcesList {
                sources: r.list(|r| {
                    Ok(StoredSource {
                        spec: r.source_spec()?,
                        content_hash: r.text()?,
                    })
                })?,
                broken: r.list(|r| {
                    Ok(BrokenSourceFile {
                        filename: r.text()?,
                        error: r.text()?,
                    })
                })?,
            },
        },
        AGENT_UPSERT_SOURCE_RESPONSE => AgentMessage::UpsertSourceResponse {
            request_id: r.u64()?,
            result: r.result(FrameReader::text, FrameReader::text)?,
        },
        AGENT_DELETE_SOURCE_RESPONSE => AgentMessage::DeleteSourceResponse {
            request_id: r.u64()?,
            result: r.result(|_| Ok(()), FrameReader::text)?,
        },
        AGENT_TEST_SOURCE_RESPONSE => AgentMessage::TestSourceResponse {
            request_id: r.u64()?,
            result: SourceProbeResult {
                ok: r.flag()?,
                http_status: r.option(FrameReader::u16)?,
                latency_ms: r.u32()?,
                series_count: usize::try_from(r.u64()?)
                    .map_err(|_| ProtocolError::MalformedFrame)?,
                sample_metrics: r.list(FrameReader::text)?,
                truncated: r.flag()?,
                error: r.option(FrameReader::text)?,
            },
        },
        AGENT_CONTROL_RESPONSE => AgentMessage::ControlResponse {
            request_id: r.u64()?,
            result: r.result(|_| Ok(()), FrameReader::control_failure)?,
        },
        AGENT_CHARTS_RESPONSE => AgentMessage::ChartsResponse {
            request_id: r.u64()?,
            charts: r.list(|r| {
                let track = r.text()?;
                let charts = LongCharts::decode(&mut Decoder::new(r.bytes()?));
                Ok((track, charts.ok_or(ProtocolError::MalformedFrame)?))
            })?,
        },
        AGENT_ERROR => AgentMessage::Error { message: r.text()? },
        _ => return Err(ProtocolError::MalformedFrame),
    };
    Ok(Some(message))
}

pub fn encode_snapshot<T: Recordable>(timestamp: Timestamp, snapshot: &T) -> AgentMessage {
    let mut encoder = Encoder::default();
    snapshot.encode(&mut encoder);
    snapshot_message::<T>(timestamp, encoder)
}

/// Also has what it takes to act on the machine, for the only client that may.
pub fn encode_owner_snapshot<T: Recordable>(timestamp: Timestamp, snapshot: &T) -> AgentMessage {
    let mut encoder = Encoder::default();
    snapshot.encode(&mut encoder);
    snapshot.encode_live(&mut encoder);
    snapshot_message::<T>(timestamp, encoder)
}

fn snapshot_message<T: Recordable>(timestamp: Timestamp, encoder: Encoder) -> AgentMessage {
    AgentMessage::Snapshot {
        track: T::NAME.to_owned(),
        version: T::VERSION,
        timestamp,
        payload: encoder.into_bytes(),
    }
}

pub fn decode_snapshot<T: Recordable>(version: u16, payload: &[u8]) -> Option<T> {
    T::decode(version, &mut Decoder::new(payload))
}

/// Reads what [`encode_owner_snapshot`] wrote.
pub fn decode_owner_snapshot<T: Recordable>(version: u16, payload: &[u8]) -> Option<T> {
    let mut input = Decoder::new(payload);
    let mut snapshot = T::decode(version, &mut input)?;
    snapshot.decode_live(&mut input)?;
    Some(snapshot)
}

fn write_frame(out: &mut impl Write, frame: &[u8]) -> Result<(), ProtocolError> {
    if frame.len() > MAX_FRAME_LEN {
        return Err(ProtocolError::FrameTooLarge(frame.len()));
    }
    let len = u32::try_from(frame.len()).map_err(|_| ProtocolError::FrameTooLarge(frame.len()))?;
    out.write_all(&len.to_le_bytes())?;
    out.write_all(frame)?;
    out.flush()?;
    Ok(())
}

fn read_frame(input: &mut impl Read) -> Result<Option<Vec<u8>>, ProtocolError> {
    let mut len_bytes = [0u8; 4];
    let mut read = 0;
    while read < len_bytes.len() {
        match input.read(&mut len_bytes[read..])? {
            0 if read == 0 => return Ok(None),
            0 => {
                return Err(ProtocolError::Io(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "truncated frame header",
                )));
            }
            n => read += n,
        }
    }
    let len = u32::from_le_bytes(len_bytes) as usize;
    if len > MAX_FRAME_LEN {
        return Err(ProtocolError::FrameTooLarge(len));
    }
    let mut buf = vec![0u8; len];
    input.read_exact(&mut buf)?;
    Ok(Some(buf))
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use monitor_core::{
        CoreUsage, CpuInfo, CpuSensors, CpuSnapshot, CpuUsage, LiveProcess, ProcessInfo,
        ProcessListSnapshot, ProcessState,
    };

    use super::*;

    #[test]
    fn charts_round_trip() {
        let request = ClientMessage::Charts {
            request_id: 7,
            tracks: vec!["cpu".into(), "gpu".into()],
            to: Timestamp(1_700_000_000_000),
            slot_ms: 60_000,
        };
        let mut bytes = Vec::new();
        write_client_message(&mut bytes, &request).unwrap();
        let read = read_client_message(&mut Cursor::new(bytes)).unwrap();
        assert_eq!(read, Some(request));

        let mut charts = LongCharts::new::<CpuSnapshot>(std::time::Duration::from_secs(60));
        charts.add(Timestamp(1_700_000_000_000), [("total".into(), 12.5)]);
        let answer = AgentMessage::ChartsResponse {
            request_id: 7,
            charts: vec![("cpu".into(), charts)],
        };
        let mut bytes = Vec::new();
        write_agent_message(&mut bytes, &answer).unwrap();
        let read = read_agent_message(&mut Cursor::new(bytes)).unwrap();
        assert_eq!(read, Some(answer));
    }

    #[test]
    fn controls_and_their_failures_round_trip() {
        let process = |reach, action| Control::Process {
            pid: 4_000_000_000,
            start_time: u64::MAX,
            reach,
            action,
        };
        let controls = [
            process(Reach::Process, ProcessAction::End),
            process(Reach::Tree, ProcessAction::Kill),
            Control::App {
                processes: vec![(1, 2), (3, 4)],
                action: ProcessAction::Pause,
            },
            Control::App {
                processes: Vec::new(),
                action: ProcessAction::Resume,
            },
            Control::StartContainer("a".into()),
            Control::ResumeContainer("b".into()),
            Control::StopContainers(vec!["c".into(), "d".into()]),
            Control::RunImage("alpine:latest".into()),
        ];
        let requests = controls.map(|control| ClientMessage::Control {
            request_id: 7,
            control,
        });
        let recording = [true, false].map(|on| ClientMessage::SetRecording { on });
        for message in requests.into_iter().chain(recording) {
            let mut bytes = Vec::new();
            write_client_message(&mut bytes, &message).unwrap();
            let read = read_client_message(&mut Cursor::new(bytes)).unwrap();
            assert_eq!(read, Some(message));
        }

        let causes = [
            FailureCause::Missing,
            FailureCause::Denied,
            FailureCause::Malformed,
            FailureCause::Unsupported,
            FailureCause::Other("no".into()),
        ];
        let failures = causes.map(|cause| {
            Err(ControlFailure {
                failed: 2,
                total: 300,
                cause,
            })
        });
        for result in failures.into_iter().chain([Ok(())]) {
            let message = AgentMessage::ControlResponse {
                request_id: 9,
                result,
            };
            let mut bytes = Vec::new();
            write_agent_message(&mut bytes, &message).unwrap();
            let read = read_agent_message(&mut Cursor::new(bytes)).unwrap();
            assert_eq!(read, Some(message));
        }
    }

    #[test]
    fn client_messages_round_trip() {
        let messages = [
            ClientMessage::Hello {
                version: PROTOCOL_VERSION,
            },
            ClientMessage::Subscribe {
                track: "cpu".into(),
            },
            ClientMessage::Unsubscribe {
                track: "cpu".into(),
            },
            ClientMessage::Survey {
                request_id: 7,
                from: Timestamp(1000),
                to: Timestamp(9000),
                levels_every_ms: Some(5000),
            },
            ClientMessage::RestoreMoment {
                request_id: 8,
                moment: Timestamp(4500),
            },
            ClientMessage::ListSources { request_id: 9 },
            ClientMessage::UpsertSource {
                request_id: 10,
                expected_hash: Some("abc123".into()),
                source: SourceSpec {
                    id: "pg".into(),
                    name: "Postgres".into(),
                    preset: Some("postgres".into()),
                    url: "http://127.0.0.1:9187/metrics".into(),
                    interval_secs: 5,
                    enabled: true,
                    include: vec!["pg_".into()],
                    max_series: 200,
                    widgets: vec![SourceWidget {
                        title: "Dependencies".into(),
                        kind: WidgetKind::Status,
                        metrics: vec!["dependency_up".into()],
                        unit: None,
                        width: WidgetWidth::Full,
                    }],
                },
            },
            ClientMessage::DeleteSource {
                request_id: 11,
                target: "broken.toml".into(),
            },
            ClientMessage::TestSource {
                request_id: 12,
                source: SourceSpec {
                    id: "draft".into(),
                    name: "Draft".into(),
                    preset: None,
                    url: "http://127.0.0.1:9121/metrics".into(),
                    interval_secs: 10,
                    enabled: true,
                    include: vec![],
                    max_series: 100,
                    widgets: vec![],
                },
            },
        ];
        let mut buf = Vec::new();
        write_magic(&mut buf).unwrap();
        for message in &messages {
            write_client_message(&mut buf, message).unwrap();
        }
        let mut reader = Cursor::new(buf);
        read_magic(&mut reader).unwrap();
        for expected in &messages {
            assert_eq!(
                read_client_message(&mut reader).unwrap().as_ref(),
                Some(expected)
            );
        }
        assert_eq!(read_client_message(&mut reader).unwrap(), None);
    }

    #[test]
    fn agent_messages_round_trip() {
        let cpu = CpuSnapshot {
            info: CpuInfo {
                model: Some("Test CPU".into()),
                cores: 4,
                threads: 8,
                ..Default::default()
            }
            .into(),
            sensors: CpuSensors {
                temperature_celsius: Some(42.5),
                ..Default::default()
            },
            usage: Some(CpuUsage {
                total: 33.25,
                cores: vec![CoreUsage {
                    id: 0,
                    usage: Some(33.25),
                    asleep: Some(10),
                }],
            }),
            history: [].into(),
            core_history: Vec::new(),
            history_end: 0,
            temperatures: monitor_core::SensorSamples::default(),
            power: monitor_core::SensorSamples::default(),
        };
        let messages = [
            AgentMessage::Welcome {
                version: PROTOCOL_VERSION,
                tracks: vec!["cpu".into(), "memory".into()],
                read_only: true,
                history_start: Some(Timestamp(1234)),
                can_configure_sources: true,
            },
            encode_snapshot(Timestamp(123_456), &cpu),
            AgentMessage::SurveyResponse {
                request_id: 7,
                history_start: Some(Timestamp(1000)),
                made: Timestamp(9000),
                recorded: vec![(Timestamp(1000), Timestamp(5000))],
                levels: vec![(Timestamp(1000), 0.25), (Timestamp(6000), 0.75)],
            },
            AgentMessage::MomentResponse {
                request_id: 8,
                records: vec![TrackRecords {
                    track: "cpu".into(),
                    entries: vec![
                        RawRecord {
                            timestamp: Timestamp(1000),
                            version: 2,
                            payload: vec![1, 2, 3],
                        },
                        RawRecord {
                            timestamp: Timestamp(2000),
                            version: 2,
                            payload: vec![4, 5],
                        },
                    ],
                }],
            },
            AgentMessage::SourcesListResponse {
                request_id: 9,
                list: SourcesList {
                    sources: vec![StoredSource {
                        spec: SourceSpec {
                            id: "pg".into(),
                            name: "Postgres".into(),
                            preset: Some("postgres".into()),
                            url: "http://127.0.0.1:9187/metrics".into(),
                            interval_secs: 5,
                            enabled: true,
                            include: vec!["pg_".into()],
                            max_series: 200,
                            widgets: vec![SourceWidget {
                                title: "Pool".into(),
                                kind: WidgetKind::Breakdown,
                                metrics: vec!["db_pool_connections".into()],
                                unit: Some("conns".into()),
                                width: WidgetWidth::Half,
                            }],
                        },
                        content_hash: "deadbeef".into(),
                    }],
                    broken: vec![BrokenSourceFile {
                        filename: "bad.toml".into(),
                        error: "parse error".into(),
                    }],
                },
            },
            AgentMessage::UpsertSourceResponse {
                request_id: 10,
                result: Ok("newhash".into()),
            },
            AgentMessage::DeleteSourceResponse {
                request_id: 11,
                result: Err("not found".into()),
            },
            AgentMessage::TestSourceResponse {
                request_id: 12,
                result: SourceProbeResult {
                    ok: true,
                    http_status: Some(200),
                    latency_ms: 3,
                    series_count: 14,
                    sample_metrics: vec!["pg_up".into()],
                    truncated: false,
                    error: None,
                },
            },
            AgentMessage::Error {
                message: "boom".into(),
            },
        ];
        let mut buf = Vec::new();
        write_magic(&mut buf).unwrap();
        for message in &messages {
            write_agent_message(&mut buf, message).unwrap();
        }
        let mut reader = Cursor::new(buf);
        read_magic(&mut reader).unwrap();
        for expected in &messages {
            assert_eq!(
                read_agent_message(&mut reader).unwrap().as_ref(),
                Some(expected)
            );
        }
        if let AgentMessage::Snapshot {
            version, payload, ..
        } = &messages[1]
        {
            let decoded: CpuSnapshot = decode_snapshot(*version, payload).unwrap();
            assert_eq!(decoded.info.model.as_deref(), Some("Test CPU"));
            assert_eq!(decoded.usage.as_ref().unwrap().total, 33.25);
        } else {
            panic!("expected snapshot");
        }
        assert_eq!(read_agent_message(&mut reader).unwrap(), None);
    }

    #[test]
    fn only_the_owner_gets_what_it_takes_to_act() {
        let process = ProcessInfo {
            pid: 7,
            name: "bash".into(),
            parent: None,
            cpu: None,
            rss_bytes: 100,
            own_bytes: None,
            state: ProcessState::Sleeping,
            live: Some(LiveProcess { start_time: 5 }),
        };
        let list = ProcessListSnapshot {
            processes: vec![process],
        };
        let payload = |message| match message {
            AgentMessage::Snapshot { payload, .. } => payload,
            other => panic!("expected a snapshot, not {other:?}"),
        };
        let version = ProcessListSnapshot::VERSION;
        let for_owner = payload(encode_owner_snapshot(Timestamp(1), &list));
        assert_eq!(
            decode_owner_snapshot(version, &for_owner),
            Some(list.clone())
        );
        let for_others = payload(encode_snapshot(Timestamp(1), &list));
        let received: ProcessListSnapshot = decode_snapshot(version, &for_others).unwrap();
        assert_eq!(received.processes[0].live, None);
        assert!(for_others.len() < for_owner.len());
    }

    #[test]
    fn rejects_invalid_magic_from_shell_noise() {
        let mut reader = Cursor::new(b"Welcome to Ubuntu 24.04\n");
        let err = read_magic(&mut reader).unwrap_err();
        assert!(matches!(
            err,
            ProtocolError::InvalidMagic([b'W', b'e', b'l', b'c'])
        ));
    }

    #[test]
    fn rejects_oversized_frame() {
        let len = (MAX_FRAME_LEN as u32 + 1).to_le_bytes();
        let mut reader = Cursor::new(len);
        let err = read_client_message(&mut reader).unwrap_err();
        assert!(matches!(err, ProtocolError::FrameTooLarge(_)));
    }

    #[test]
    fn decodes_v1_welcome_frame_cleanly() {
        // Exact v1 wire encoding (no trailing `history_start` option).
        let mut enc = Encoder::default();
        enc.integer(u64::from(AGENT_WELCOME));
        enc.integer(1);
        enc.list(&["cpu"], |out, track| out.text(track));
        enc.flag(true);
        let mut framed = Vec::new();
        write_frame(&mut framed, &enc.into_bytes()).unwrap();

        let mut reader = Cursor::new(framed);
        assert_eq!(
            read_agent_message(&mut reader).unwrap(),
            Some(AgentMessage::Welcome {
                version: 1,
                tracks: vec!["cpu".into()],
                read_only: true,
                history_start: None,
                can_configure_sources: false,
            })
        );
    }

    #[test]
    fn decodes_v2_welcome_frame_cleanly() {
        let mut w = FrameWriter::default();
        w.u8(AGENT_WELCOME);
        w.u16(2);
        w.list(&["cpu"], |w, track| w.text(track));
        w.flag(true);
        w.option(Some(Timestamp(42)), FrameWriter::timestamp);
        let mut framed = Vec::new();
        write_frame(&mut framed, &w.into_bytes()).unwrap();

        let mut reader = Cursor::new(framed);
        assert_eq!(
            read_agent_message(&mut reader).unwrap(),
            Some(AgentMessage::Welcome {
                version: 2,
                tracks: vec!["cpu".into()],
                read_only: true,
                history_start: Some(Timestamp(42)),
                can_configure_sources: false,
            })
        );
    }
}
