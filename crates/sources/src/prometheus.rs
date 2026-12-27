//! Prometheus text exposition format parser (counters, gauges, HELP, labels, include filter).

use std::collections::HashMap;

use monitor_core::MetricKind;

#[derive(Debug, Clone, PartialEq)]
pub struct ParsedSample {
    pub name: String,
    pub help: Option<String>,
    pub kind: MetricKind,
    pub labels: Vec<(String, String)>,
    pub value: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ParsedScrape {
    pub samples: Vec<ParsedSample>,
    pub truncated: bool,
}

/// Parses Prometheus text exposition format into sorted, filtered, cardinality-capped samples.
pub fn parse(body: &str, include: &[String], max_series: usize) -> ParsedScrape {
    let mut help_map: HashMap<String, String> = HashMap::new();
    let mut type_map: HashMap<String, MetricKind> = HashMap::new();
    let mut samples = Vec::new();
    let mut truncated = false;

    for raw_line in body.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(comment) = line.strip_prefix('#') {
            let comment = comment.trim_start();
            if let Some(rest) = comment.strip_prefix("HELP ") {
                if let Some((metric, text)) = rest.split_once(char::is_whitespace) {
                    help_map.insert(metric.to_owned(), text.trim().to_owned());
                }
            } else if let Some(rest) = comment.strip_prefix("TYPE ")
                && let Some((metric, kind_str)) = rest.split_once(char::is_whitespace)
            {
                let kind = match kind_str.trim().to_ascii_lowercase().as_str() {
                    "counter" => MetricKind::Counter,
                    "gauge" => MetricKind::Gauge,
                    _ => MetricKind::Gauge,
                };
                type_map.insert(metric.to_owned(), kind);
            }
            continue;
        }

        let Some((name, labels, value)) = parse_sample_line(line) else {
            continue;
        };
        if !value.is_finite() {
            continue;
        }
        if !include.is_empty()
            && !include
                .iter()
                .any(|prefix| !prefix.is_empty() && name.starts_with(prefix))
        {
            continue;
        }
        if samples.len() >= max_series {
            truncated = true;
            continue;
        }

        let help = help_map
            .get(&name)
            .cloned()
            .or_else(|| strip_sample_suffix(&name).and_then(|base| help_map.get(base).cloned()));
        let kind = type_map
            .get(&name)
            .copied()
            .or_else(|| strip_sample_suffix(&name).and_then(|base| type_map.get(base).copied()))
            .unwrap_or(MetricKind::Gauge);

        samples.push(ParsedSample {
            name,
            help,
            kind,
            labels,
            value,
        });
    }

    samples.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.labels.cmp(&b.labels)));
    ParsedScrape { samples, truncated }
}

fn strip_sample_suffix(name: &str) -> Option<&str> {
    for suffix in ["_bucket", "_sum", "_count", "_total"] {
        if let Some(base) = name.strip_suffix(suffix) {
            return Some(base);
        }
    }
    None
}

type RawSample = (String, Vec<(String, String)>, f64);

fn parse_sample_line(line: &str) -> Option<RawSample> {
    let (metric_part, rest) = if let Some(brace_idx) = line.find('{') {
        let name = line[..brace_idx].trim();
        let after_open = &line[brace_idx + 1..];
        let (labels, after_close) = parse_labels(after_open)?;
        ((name, labels), after_close)
    } else {
        let mut parts = line.splitn(2, char::is_whitespace);
        let name = parts.next()?.trim();
        let after = parts.next()?;
        ((name, Vec::new()), after)
    };

    if metric_part.0.is_empty() {
        return None;
    }

    let value_str = rest.split_whitespace().next()?;
    let value = match value_str {
        "+Inf" | "Inf" => f64::INFINITY,
        "-Inf" => f64::NEG_INFINITY,
        "NaN" => f64::NAN,
        other => other.parse::<f64>().ok()?,
    };
    Some((metric_part.0.to_owned(), metric_part.1, value))
}

fn parse_labels(input: &str) -> Option<(Vec<(String, String)>, &str)> {
    let mut labels = Vec::new();
    let mut s = input;

    loop {
        s = s.trim_start();
        if let Some(after) = s.strip_prefix('}') {
            labels.sort_by(|a: &(String, String), b: &(String, String)| a.0.cmp(&b.0));
            return Some((labels, after));
        }
        let eq_idx = s.find('=')?;
        let key = s[..eq_idx].trim();
        if key.is_empty() {
            return None;
        }
        s = s[eq_idx + 1..].trim_start();
        s = s.strip_prefix('"')?;

        let mut value = String::new();
        let mut chars = s.char_indices();
        let mut closed_at = None;
        while let Some((idx, ch)) = chars.next() {
            match ch {
                '\\' => {
                    let (_, escaped) = chars.next()?;
                    match escaped {
                        '\\' => value.push('\\'),
                        '"' => value.push('"'),
                        'n' => value.push('\n'),
                        other => value.push(other),
                    }
                }
                '"' => {
                    closed_at = Some(idx + 1);
                    break;
                }
                other => value.push(other),
            }
        }
        let end = closed_at?;
        labels.push((key.to_owned(), value));
        s = s[end..].trim_start();
        if let Some(after_comma) = s.strip_prefix(',') {
            s = after_comma;
        } else {
            let after_brace = s.strip_prefix('}')?;
            labels.sort_by(|a, b| a.0.cmp(&b.0));
            return Some((labels, after_brace));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_help_type_labels_and_filters() {
        let body = r#"
# HELP pg_up Whether postgres is reachable
# TYPE pg_up gauge
pg_up 1
# TYPE pg_stat_database_xact_commit counter
pg_stat_database_xact_commit{datname="app\"db",mode="rw"} 42.5 1700000000
ignored_metric 99
nan_metric NaN
inf_metric +Inf
"#;
        let parsed = parse(body, &["pg_".into()], 10);
        assert!(!parsed.truncated);
        assert_eq!(parsed.samples.len(), 2);

        let xact = &parsed.samples[0];
        assert_eq!(xact.name, "pg_stat_database_xact_commit");
        assert_eq!(xact.kind, MetricKind::Counter);
        assert_eq!(
            xact.labels,
            vec![
                ("datname".into(), "app\"db".into()),
                ("mode".into(), "rw".into())
            ]
        );
        assert_eq!(xact.value, 42.5);

        let up = &parsed.samples[1];
        assert_eq!(up.name, "pg_up");
        assert_eq!(up.kind, MetricKind::Gauge);
        assert_eq!(up.help.as_deref(), Some("Whether postgres is reachable"));
        assert_eq!(up.value, 1.0);
    }

    #[test]
    fn enforces_max_series_truncation() {
        let body = "m_a 1\nm_b 2\nm_c 3\n";
        let parsed = parse(body, &[], 2);
        assert!(parsed.truncated);
        assert_eq!(parsed.samples.len(), 2);
    }
}
