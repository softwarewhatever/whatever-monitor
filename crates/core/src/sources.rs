//! Shared configuration, validation, presets, and snapshot types for external Prometheus sources.

use std::{net::IpAddr, sync::Arc};

use serde::{Deserialize, Serialize};

use crate::Timestamp;

pub const MAX_SOURCES: usize = 32;
pub const MAX_SERIES_PER_SOURCE: u32 = 500;
pub const MIN_INTERVAL_SECS: u32 = 1;
pub const MAX_INTERVAL_SECS: u32 = 300;
pub const DEFAULT_INTERVAL_SECS: u32 = 5;
pub const DEFAULT_MAX_SERIES: u32 = 200;
pub const MAX_INCLUDE_PREFIXES: usize = 64;
pub const MAX_SOURCE_NAME_LEN: usize = 80;
pub const MAX_SOURCE_ID_LEN: usize = 64;
pub const SOURCE_HISTORY_LEN: usize = 60;
pub const MAX_WIDGETS_PER_SOURCE: usize = 24;
pub const MAX_WIDGET_METRICS: usize = 16;
pub const MAX_WIDGET_TITLE_LEN: usize = 80;

/// Visual card kind rendered on the source's Dashboard tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WidgetKind {
    Status,
    Stat,
    Breakdown,
    Chart,
}

/// Grid column span of a [`SourceWidget`] inside the 2-column dashboard layout.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WidgetWidth {
    #[default]
    Half,
    Full,
}

/// Declarative dashboard widget persisted under `[[widgets]]` inside `sources.d/<id>.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceWidget {
    pub title: String,
    pub kind: WidgetKind,
    /// Metric family names (e.g. `db_pool_connections`) or exact `series_key`s.
    pub metrics: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    #[serde(default)]
    pub width: WidgetWidth,
}

/// TOML body stored inside `sources.d/<id>.toml`.
///
/// The canonical source ID is always the filename stem `<id>`, never duplicated inside the file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceFileBody {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset: Option<String>,
    pub url: String,
    #[serde(default = "default_interval_secs")]
    pub interval_secs: u32,
    #[serde(default = "default_enabled")]
    pub enabled: bool,
    #[serde(default)]
    pub include: Vec<String>,
    #[serde(default = "default_max_series")]
    pub max_series: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub widgets: Vec<SourceWidget>,
}

fn default_interval_secs() -> u32 {
    DEFAULT_INTERVAL_SECS
}

fn default_enabled() -> bool {
    true
}

fn default_max_series() -> u32 {
    DEFAULT_MAX_SERIES
}

/// Complete specification of one external Prometheus scrape source.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceSpec {
    /// Canonical slug matching the filename `<id>.toml`.
    pub id: String,
    pub name: String,
    pub preset: Option<String>,
    pub url: String,
    pub interval_secs: u32,
    pub enabled: bool,
    pub include: Vec<String>,
    pub max_series: u32,
    #[serde(default)]
    pub widgets: Vec<SourceWidget>,
}

impl SourceSpec {
    pub fn from_body(id: String, body: SourceFileBody) -> Self {
        Self {
            id,
            name: body.name,
            preset: body.preset,
            url: body.url,
            interval_secs: body.interval_secs,
            enabled: body.enabled,
            include: body.include,
            max_series: body.max_series,
            widgets: body.widgets,
        }
    }

    pub fn to_body(&self) -> SourceFileBody {
        SourceFileBody {
            name: self.name.trim().to_owned(),
            preset: self
                .preset
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
            url: self.url.trim().to_owned(),
            interval_secs: self.interval_secs,
            enabled: self.enabled,
            include: self
                .include
                .iter()
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect(),
            max_series: self.max_series,
            widgets: self
                .widgets
                .iter()
                .map(|w| SourceWidget {
                    title: w.title.trim().to_owned(),
                    kind: w.kind,
                    metrics: w
                        .metrics
                        .iter()
                        .map(|m| m.trim())
                        .filter(|m| !m.is_empty())
                        .map(str::to_owned)
                        .collect(),
                    unit: w
                        .unit
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned),
                    width: w.width,
                })
                .collect(),
        }
    }
}

/// A valid source loaded from `sources.d/<id>.toml` along with its content hash for optimistic
/// concurrency control on updates.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredSource {
    pub spec: SourceSpec,
    pub content_hash: String,
}

/// A file inside `sources.d/` that failed validation or TOML parsing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrokenSourceFile {
    pub filename: String,
    pub error: String,
}

/// Listing of all healthy sources and any broken files inside `sources.d/`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourcesList {
    pub sources: Vec<StoredSource>,
    pub broken: Vec<BrokenSourceFile>,
}

/// Result of a live test scrape executed on the target host before saving.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceProbeResult {
    pub ok: bool,
    pub http_status: Option<u16>,
    pub latency_ms: u32,
    pub series_count: usize,
    pub sample_metrics: Vec<String>,
    pub truncated: bool,
    pub error: Option<String>,
}

/// Declarative starter preset for common Prometheus exporters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SourcePreset {
    pub id: &'static str,
    pub label: &'static str,
    pub default_url: &'static str,
    pub interval_secs: u32,
    pub include: &'static [&'static str],
    pub hint: &'static str,
}

pub const SOURCE_PRESETS: &[SourcePreset] = &[
    SourcePreset {
        id: "postgres",
        label: "PostgreSQL",
        default_url: "http://127.0.0.1:9187/metrics",
        interval_secs: 5,
        include: &[
            "pg_up",
            "pg_stat_database_",
            "pg_stat_activity_",
            "pg_locks_",
        ],
        hint: "Requires postgres_exporter on :9187",
    },
    SourcePreset {
        id: "redis",
        label: "Redis",
        default_url: "http://127.0.0.1:9121/metrics",
        interval_secs: 5,
        include: &[
            "redis_up",
            "redis_connected_clients",
            "redis_memory_used_bytes",
            "redis_commands_processed_total",
            "redis_keyspace_",
        ],
        hint: "Requires redis_exporter on :9121",
    },
    SourcePreset {
        id: "nginx",
        label: "Nginx",
        default_url: "http://127.0.0.1:9113/metrics",
        interval_secs: 5,
        include: &[
            "nginx_up",
            "nginx_connections_",
            "nginx_http_requests_total",
        ],
        hint: "Requires nginx-prometheus-exporter on :9113",
    },
    SourcePreset {
        id: "caddy",
        label: "Caddy",
        default_url: "http://127.0.0.1:2019/metrics",
        interval_secs: 5,
        include: &[
            "caddy_http_requests_total",
            "caddy_http_request_duration_",
            "process_resident_memory_bytes",
        ],
        hint: "Uses Caddy's built-in admin metrics on :2019",
    },
    SourcePreset {
        id: "node",
        label: "Node Exporter",
        default_url: "http://127.0.0.1:9100/metrics",
        interval_secs: 10,
        include: &["node_load", "node_systemd_unit_state", "node_filesystem_"],
        hint: "Requires node_exporter on :9100",
    },
    SourcePreset {
        id: "custom",
        label: "Custom Prometheus",
        default_url: "http://127.0.0.1:9090/metrics",
        interval_secs: 5,
        include: &[],
        hint: "Any Prometheus /metrics HTTP endpoint",
    },
];

pub fn find_preset(id: &str) -> Option<&'static SourcePreset> {
    SOURCE_PRESETS.iter().find(|preset| preset.id == id)
}

/// Validates a canonical source ID (`<id>.toml` stem).
///
/// Strictly forbids path traversal characters, uppercase letters, spaces, and empty/overlong IDs.
pub fn validate_source_id(id: &str) -> Result<(), String> {
    if id.is_empty() || id.len() > MAX_SOURCE_ID_LEN {
        return Err(format!(
            "source id must be between 1 and {MAX_SOURCE_ID_LEN} characters"
        ));
    }
    let bytes = id.as_bytes();
    if !(bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit()) {
        return Err("source id must start with a lowercase letter or digit".into());
    }
    if !bytes
        .iter()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-' || *b == b'_')
    {
        return Err("source id may only contain lowercase letters, digits, '-' and '_'".into());
    }
    Ok(())
}

/// Converts a display name into a valid filename slug.
pub fn slugify_source_id(name: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in name.chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_lowercase() || lower.is_ascii_digit() {
            out.push(lower);
            prev_dash = false;
        } else if (lower == '-' || lower == '_' || lower.is_whitespace())
            && !out.is_empty()
            && !prev_dash
        {
            out.push(if lower == '_' { '_' } else { '-' });
            prev_dash = true;
        }
        if out.len() >= MAX_SOURCE_ID_LEN {
            break;
        }
    }
    while out.ends_with('-') || out.ends_with('_') {
        out.pop();
    }
    if out.is_empty() { "source".into() } else { out }
}

/// Validated HTTP URL components reused directly by the sync scraper client.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedHttpUrl {
    pub host: String,
    pub port: u16,
    pub path_and_query: String,
    pub host_header: String,
}

/// Validates a scrape endpoint URL and enforces loopback-only restriction unless explicitly allowed.
pub fn validate_source_url(url: &str, allow_remote_targets: bool) -> Result<ParsedHttpUrl, String> {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return Err("endpoint URL cannot be empty".into());
    }
    if trimmed.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err("endpoint URL contains control characters".into());
    }
    let rest = trimmed
        .strip_prefix("http://")
        .ok_or_else(|| "endpoint URL must start with http://".to_owned())?;

    let (authority, path_and_query) = match rest.find('/') {
        Some(idx) => {
            let (auth, path) = rest.split_at(idx);
            let path = path.split('#').next().unwrap_or(path);
            (auth, path.to_owned())
        }
        None => match rest.find('?') {
            Some(idx) => {
                let (auth, query) = rest.split_at(idx);
                let query = query.split('#').next().unwrap_or(query);
                (auth, format!("/{query}"))
            }
            None => (rest.split('#').next().unwrap_or(rest), "/".to_owned()),
        },
    };

    if authority.is_empty() {
        return Err("endpoint URL is missing a host".into());
    }
    if authority.contains('@') {
        return Err("endpoint URL must not contain userinfo".into());
    }

    let (host, port, host_header) = if let Some(after_bracket) = authority.strip_prefix('[') {
        let end = after_bracket
            .find(']')
            .ok_or_else(|| "endpoint URL has an unclosed IPv6 host".to_owned())?;
        let ipv6 = &after_bracket[..end];
        let tail = &after_bracket[end + 1..];
        let port = if tail.is_empty() {
            80
        } else if let Some(port_str) = tail.strip_prefix(':') {
            parse_port(port_str)?
        } else {
            return Err("endpoint URL has an invalid host/port".into());
        };
        let host_header = if tail.is_empty() {
            format!("[{ipv6}]")
        } else {
            format!("[{ipv6}]:{port}")
        };
        (ipv6.to_owned(), port, host_header)
    } else if let Some((h, port_str)) = authority.rsplit_once(':') {
        let port = parse_port(port_str)?;
        (h.to_owned(), port, format!("{h}:{port}"))
    } else {
        (authority.to_owned(), 80, authority.to_owned())
    };

    if host.is_empty() {
        return Err("endpoint URL is missing a host".into());
    }

    if !allow_remote_targets && !is_loopback_host(&host) {
        return Err(
            "only loopback URLs (127.0.0.1, localhost, [::1]) are allowed unless --allow-remote-targets is enabled"
                .into(),
        );
    }

    Ok(ParsedHttpUrl {
        host,
        port,
        path_and_query,
        host_header,
    })
}

fn parse_port(port_str: &str) -> Result<u16, String> {
    let port: u16 = port_str
        .parse()
        .map_err(|_| format!("invalid port '{port_str}'"))?;
    if port == 0 {
        return Err("port must be between 1 and 65535".into());
    }
    Ok(port)
}

pub fn is_loopback_host(host: &str) -> bool {
    if host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

/// Validates a complete [`SourceSpec`] before writing it to `sources.d/<id>.toml`.
pub fn validate_source(spec: &SourceSpec, allow_remote_targets: bool) -> Result<(), String> {
    validate_source_id(&spec.id)?;
    validate_source_fields(spec, allow_remote_targets)
}

/// Validates all fields of a [`SourceSpec`] except `id` (used for live test probes on drafts).
pub fn validate_source_fields(spec: &SourceSpec, allow_remote_targets: bool) -> Result<(), String> {
    let name = spec.name.trim();
    if name.is_empty() || name.len() > MAX_SOURCE_NAME_LEN {
        return Err(format!(
            "source name must be between 1 and {MAX_SOURCE_NAME_LEN} characters"
        ));
    }
    validate_source_url(&spec.url, allow_remote_targets)?;
    if !(MIN_INTERVAL_SECS..=MAX_INTERVAL_SECS).contains(&spec.interval_secs) {
        return Err(format!(
            "interval must be between {MIN_INTERVAL_SECS} and {MAX_INTERVAL_SECS} seconds"
        ));
    }
    if !(1..=MAX_SERIES_PER_SOURCE).contains(&spec.max_series) {
        return Err(format!(
            "max series must be between 1 and {MAX_SERIES_PER_SOURCE}"
        ));
    }
    if spec.include.len() > MAX_INCLUDE_PREFIXES {
        return Err(format!(
            "at most {MAX_INCLUDE_PREFIXES} include prefixes are allowed"
        ));
    }
    if spec.widgets.len() > MAX_WIDGETS_PER_SOURCE {
        return Err(format!(
            "at most {MAX_WIDGETS_PER_SOURCE} widgets are allowed per source"
        ));
    }
    for widget in &spec.widgets {
        let title = widget.title.trim();
        if title.is_empty() || title.len() > MAX_WIDGET_TITLE_LEN {
            return Err(format!(
                "widget title must be between 1 and {MAX_WIDGET_TITLE_LEN} characters"
            ));
        }
        let valid_metrics = widget
            .metrics
            .iter()
            .filter(|m| !m.trim().is_empty())
            .count();
        if !(1..=MAX_WIDGET_METRICS).contains(&valid_metrics) {
            return Err(format!(
                "widget '{title}' must select between 1 and {MAX_WIDGET_METRICS} metrics"
            ));
        }
    }
    Ok(())
}

/// Returns true for standard Prometheus health/up metrics (`up` or `*_up`).
pub fn is_status_metric(name: &str) -> bool {
    name == "up" || name.ends_with("_up")
}

/// Turns a snake_case Prometheus metric name into a readable dashboard title.
pub fn humanize_metric_name(name: &str) -> String {
    if name == "dependency_up" {
        return "Dependencies".to_owned();
    }
    let trimmed = name.strip_suffix("_total").unwrap_or(name);
    let words: Vec<String> = trimmed
        .split('_')
        .filter(|part| !part.is_empty())
        .enumerate()
        .map(|(idx, word)| {
            let lower = word.to_ascii_lowercase();
            match lower.as_str() {
                "http" => "HTTP".to_owned(),
                "db" => "DB".to_owned(),
                "sql" => "SQL".to_owned(),
                "api" => "API".to_owned(),
                "cpu" => "CPU".to_owned(),
                "ram" => "RAM".to_owned(),
                "pg" => "PG".to_owned(),
                "tcp" => "TCP".to_owned(),
                "tls" => "TLS".to_owned(),
                "id" => "ID".to_owned(),
                "url" => "URL".to_owned(),
                "dns" => "DNS".to_owned(),
                "io" => "IO".to_owned(),
                "in" | "of" | "to" | "per" | "for" if idx > 0 => lower,
                _ => {
                    let mut chars = lower.chars();
                    match chars.next() {
                        Some(first) => first.to_ascii_uppercase().to_string() + chars.as_str(),
                        None => String::new(),
                    }
                }
            }
        })
        .collect();
    if words.is_empty() {
        name.to_owned()
    } else {
        words.join(" ")
    }
}

/// Splits the unit that Prometheus names end with from the rest: `http_latency_ms` is a latency in
/// milliseconds.
pub fn split_metric_unit(name: &str) -> (&str, Option<&'static str>) {
    const UNITS: [(&str, &str); 6] = [
        ("_milliseconds", "ms"),
        ("_ms", "ms"),
        ("_seconds", "seconds"),
        ("_bytes", "bytes"),
        ("_celsius", "°C"),
        ("_percent", "%"),
    ];
    let base = name.strip_suffix("_total").unwrap_or(name);
    // A moment, and not how long something took.
    if base.ends_with("_timestamp_seconds") {
        return (base, None);
    }
    UNITS
        .iter()
        .find_map(|(suffix, unit)| {
            let rest = base.strip_suffix(suffix)?;
            (!rest.is_empty()).then_some((rest, Some(*unit)))
        })
        .unwrap_or((base, None))
}

/// What a source shows until its user chooses something else: whether its services are up, and a
/// chart for each other metric.
pub fn synthesize_auto_widgets(reading: &SourceReading) -> Vec<SourceWidget> {
    let mut status_names: Vec<String> = Vec::new();
    let mut families: Vec<&str> = Vec::new();
    for metric in &reading.metrics {
        if is_status_metric(&metric.name) {
            if !status_names.contains(&metric.name) {
                status_names.push(metric.name.clone());
            }
        } else if !families.contains(&metric.name.as_str()) {
            families.push(&metric.name);
        }
    }

    let mut widgets = Vec::new();
    if !status_names.is_empty() {
        let title = if status_names.iter().any(|n| n == "dependency_up") {
            "Services & Dependencies"
        } else {
            "Service Status"
        };
        status_names.truncate(MAX_WIDGET_METRICS);
        widgets.push(SourceWidget {
            title: title.to_owned(),
            kind: WidgetKind::Status,
            metrics: status_names,
            unit: None,
            width: WidgetWidth::Full,
        });
    }

    families.truncate(MAX_WIDGETS_PER_SOURCE - widgets.len());
    let count = families.len();
    widgets.extend(families.into_iter().enumerate().map(|(index, name)| {
        let (base, unit) = split_metric_unit(name);
        let mut title = humanize_metric_name(base);
        title.truncate(title.floor_char_boundary(MAX_WIDGET_TITLE_LEN));
        // There are two columns: an odd one at the end would leave a hole next to it.
        let fills_the_row = index + 1 == count && !count.is_multiple_of(2);
        SourceWidget {
            title,
            kind: WidgetKind::Chart,
            metrics: vec![name.to_owned()],
            unit: unit.map(str::to_owned),
            width: if fills_the_row {
                WidgetWidth::Full
            } else {
                WidgetWidth::Half
            },
        }
    }));
    widgets
}

/// Whether a scraped metric belongs to a counter or gauge family.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MetricKind {
    Counter,
    Gauge,
}

/// One scraped Prometheus time series belonging to an external source.
#[derive(Debug, Clone, PartialEq)]
pub struct SourceMetric {
    pub name: String,
    pub help: Option<String>,
    pub kind: MetricKind,
    pub labels: Vec<(String, String)>,
    /// `None` while its source is down. It is then only there for its history.
    pub value: Option<f64>,
    /// Rate per second for counters, computed from consecutive samples.
    pub rate: Option<f64>,
    /// Derived rolling sparkline history (not persisted directly; rebuilt in `Recordable::restore`).
    pub history: Arc<[Option<f32>]>,
    /// Total samples seen for this series' rolling window.
    pub history_end: u64,
}

impl SourceMetric {
    /// What charts show: the rate of a counter, and the value of anything else. A counter has no rate
    /// before its second sample. Its total is not a substitute: it would dwarf every rate after it.
    pub fn plot_value(&self) -> Option<f32> {
        let raw = match self.kind {
            MetricKind::Counter => self.rate?,
            MetricKind::Gauge => self.value?,
        };
        raw.is_finite().then_some(raw as f32)
    }

    /// What is left of it once its source is down: its history, until that has nothing left either.
    pub fn unmeasured(self) -> Self {
        Self {
            value: None,
            rate: None,
            ..self
        }
    }

    pub fn has_history(&self) -> bool {
        self.history.iter().any(Option::is_some)
    }

    /// Formats labels as `k="v", ...`, or empty string when unlabeled.
    pub fn formatted_labels(&self) -> String {
        if self.labels.is_empty() {
            return String::new();
        }
        self.labels
            .iter()
            .map(|(k, v)| format!("{k}=\"{v}\""))
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// Stable identifier for pinning this metric series onto a chart.
    pub fn series_key(&self) -> String {
        if self.labels.is_empty() {
            self.name.clone()
        } else {
            format!("{}{{{}}}", self.name, self.formatted_labels())
        }
    }
}

/// Availability state of an external source at its last scrape.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceHealth {
    Up {
        scraped_at: Timestamp,
        latency_ms: u32,
        truncated: bool,
    },
    Down {
        scraped_at: Timestamp,
        reason: String,
    },
    Disabled,
}

/// Latest recorded state and metrics for one configured external source.
#[derive(Debug, Clone, PartialEq)]
pub struct SourceReading {
    pub id: String,
    pub name: String,
    pub preset: Option<String>,
    pub url: String,
    pub interval_secs: u32,
    pub health: SourceHealth,
    pub metrics: Vec<SourceMetric>,
}

/// Snapshot of all external Prometheus sources at one moment.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ExternalSourcesSnapshot {
    pub sources: Vec<SourceReading>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_source_ids_strictly() {
        assert!(validate_source_id("postgres").is_ok());
        assert!(validate_source_id("prod-redis_1").is_ok());
        assert!(validate_source_id("0-api").is_ok());

        for bad in [
            "",
            ".",
            "..",
            "../etc/passwd",
            "a/b",
            "a\\b",
            "-leading-dash",
            "_leading_underscore",
            "Upper",
            "has space",
            "postgres.toml",
        ] {
            assert!(validate_source_id(bad).is_err(), "expected err for {bad:?}");
        }
        assert!(validate_source_id(&"a".repeat(MAX_SOURCE_ID_LEN + 1)).is_err());
    }

    #[test]
    fn slugifies_display_names() {
        assert_eq!(slugify_source_id("Main Postgres DB"), "main-postgres-db");
        assert_eq!(slugify_source_id("redis_01!"), "redis_01");
        assert_eq!(slugify_source_id("   "), "source");
    }

    #[test]
    fn validates_loopback_urls_by_default() {
        let parsed = validate_source_url("http://127.0.0.1:9187/metrics?foo=1", false).unwrap();
        assert_eq!(parsed.host, "127.0.0.1");
        assert_eq!(parsed.port, 9187);
        assert_eq!(parsed.path_and_query, "/metrics?foo=1");
        assert_eq!(parsed.host_header, "127.0.0.1:9187");

        assert!(validate_source_url("http://localhost:9121/metrics", false).is_ok());
        assert!(validate_source_url("http://[::1]:9113/metrics", false).is_ok());

        assert!(validate_source_url("http://169.254.169.254/latest/meta-data/", false).is_err());
        assert!(validate_source_url("http://10.0.0.5:9100/metrics", false).is_err());
        assert!(validate_source_url("https://127.0.0.1:9100/metrics", false).is_err());
        assert!(validate_source_url("http://user:pass@127.0.0.1:9100/metrics", false).is_err());

        assert!(validate_source_url("http://10.0.0.5:9100/metrics", true).is_ok());
    }

    #[test]
    fn humanizes_prometheus_metric_names() {
        assert_eq!(
            humanize_metric_name("appointments_created_total"),
            "Appointments Created"
        );
        assert_eq!(
            humanize_metric_name("db_pool_connections"),
            "DB Pool Connections"
        );
        assert_eq!(
            humanize_metric_name("http_requests_in_flight"),
            "HTTP Requests in Flight"
        );
        assert_eq!(humanize_metric_name("dependency_up"), "Dependencies");
    }

    #[test]
    fn synthesizes_dashboard_widgets_from_scraped_metrics() {
        let metric =
            |name: &str, kind: MetricKind, labels: &[(&str, &str)], value: f64| SourceMetric {
                name: name.into(),
                help: None,
                kind,
                labels: labels
                    .iter()
                    .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                    .collect(),
                value: Some(value),
                rate: (kind == MetricKind::Counter).then_some(0.0),
                history: [].into(),
                history_end: 0,
            };
        let reading = SourceReading {
            id: "api".into(),
            name: "API".into(),
            preset: Some("custom".into()),
            url: "http://127.0.0.1:9090/metrics".into(),
            interval_secs: 5,
            health: SourceHealth::Up {
                scraped_at: Timestamp(1000),
                latency_ms: 2,
                truncated: false,
            },
            metrics: vec![
                metric(
                    "appointments_created_total",
                    MetricKind::Counter,
                    &[("source", "business")],
                    0.0,
                ),
                metric(
                    "appointments_created_total",
                    MetricKind::Counter,
                    &[("source", "customer")],
                    0.0,
                ),
                metric(
                    "db_pool_connections",
                    MetricKind::Gauge,
                    &[("state", "active")],
                    0.0,
                ),
                metric(
                    "db_pool_connections",
                    MetricKind::Gauge,
                    &[("state", "idle")],
                    5.0,
                ),
                metric(
                    "dependency_up",
                    MetricKind::Gauge,
                    &[("name", "postgres")],
                    1.0,
                ),
                metric(
                    "dependency_up",
                    MetricKind::Gauge,
                    &[("name", "redis")],
                    1.0,
                ),
                metric("http_requests_in_flight", MetricKind::Gauge, &[], 0.0),
                metric("http_requests_total", MetricKind::Counter, &[], 0.0),
            ],
        };

        let widgets = synthesize_auto_widgets(&reading);
        assert_eq!(widgets.len(), 5);
        assert!(widgets[1..].iter().all(|w| w.kind == WidgetKind::Chart));
        assert!(widgets[1..].iter().all(|w| w.width == WidgetWidth::Half));
        assert_eq!(widgets[0].kind, WidgetKind::Status);
        assert_eq!(widgets[0].width, WidgetWidth::Full);
        assert_eq!(widgets[0].title, "Services & Dependencies");
        assert_eq!(widgets[1].title, "Appointments Created");
        assert_eq!(widgets[2].title, "DB Pool Connections");
        assert_eq!(widgets[3].title, "HTTP Requests in Flight");
        assert_eq!(widgets[4].title, "HTTP Requests");

        // With an odd number of charts, the last one fills its row.
        let mut odd = reading;
        odd.metrics
            .push(metric("queue_age_seconds", MetricKind::Gauge, &[], 5.0));
        let widgets = synthesize_auto_widgets(&odd);
        let last = widgets.last().unwrap();
        assert_eq!(last.width, WidgetWidth::Full);
        assert_eq!(last.title, "Queue Age");
        assert_eq!(last.unit.as_deref(), Some("seconds"));
    }

    #[test]
    fn units_come_from_the_names_of_metrics() {
        for (name, expected) in [
            ("http_latency_ms", ("http_latency", Some("ms"))),
            ("node_cpu_seconds_total", ("node_cpu", Some("seconds"))),
            (
                "process_start_timestamp_seconds",
                ("process_start_timestamp_seconds", None),
            ),
            ("http_requests_total", ("http_requests", None)),
            ("payments_stuck", ("payments_stuck", None)),
        ] {
            assert_eq!(split_metric_unit(name), expected);
        }
    }

    #[test]
    fn a_counter_is_plotted_only_once_it_has_a_rate() {
        let mut metric = SourceMetric {
            name: "http_requests_total".into(),
            help: None,
            kind: MetricKind::Counter,
            labels: vec![],
            value: Some(6856.0),
            rate: None,
            history: [].into(),
            history_end: 0,
        };
        assert_eq!(metric.plot_value(), None);
        metric.rate = Some(0.5);
        assert_eq!(metric.plot_value(), Some(0.5));
    }
}
