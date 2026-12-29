//! Collector running external Prometheus scrapes according to `SourceStore`.

use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
    time::{Duration, Instant},
};

use monitor_core::{
    Collector, ExternalSourcesSnapshot, Failure, FailureCause, FailureLog, LoadFailure, MetricKind,
    SOURCE_HISTORY_LEN, SourceHealth, SourceMetric, SourceReading, SourceSpec, Timestamp,
};

use crate::{http, prometheus, store::SourceStore};

const DIR_POLL_INTERVAL: Duration = Duration::from_secs(5);

type SeriesKey = (String, Vec<(String, String)>);

struct SourceState {
    next_scrape: Instant,
    last_reading: SourceReading,
    prev_counters: HashMap<SeriesKey, (Timestamp, f64)>,
    history: HashMap<SeriesKey, (Vec<Option<f32>>, u64)>,
}

impl SourceState {
    /// Leaves a gap in every chart, for a scrape that got nothing. Returns what still has a history.
    fn miss(&mut self) -> Vec<SourceMetric> {
        for (samples, end) in self.history.values_mut() {
            push_sample(samples, end, None);
        }
        let metrics = std::mem::take(&mut self.last_reading.metrics);
        let with_history = metrics.into_iter().filter_map(|metric| {
            let key = (metric.name.clone(), metric.labels.clone());
            let (samples, end) = self.history.get(&key)?;
            let metric = SourceMetric {
                history: samples.clone().into(),
                history_end: *end,
                ..metric.unmeasured()
            };
            metric.has_history().then_some(metric)
        });
        with_history.collect()
    }
}

fn push_sample(samples: &mut Vec<Option<f32>>, end: &mut u64, sample: Option<f32>) {
    samples.push(sample);
    let excess = samples.len().saturating_sub(SOURCE_HISTORY_LEN);
    samples.drain(..excess);
    *end += 1;
}

/// Polls `SourceStore` and scrapes due Prometheus endpoints without blocking other collectors.
pub struct ExternalSourcesCollector {
    store: Arc<SourceStore>,
    states: HashMap<String, SourceState>,
    last_dir_poll: Instant,
    failures: FailureLog,
}

/// How often it looks for sources that are due.
const TICK: Duration = Duration::from_secs(1);

/// When a source is due that was scraped in the tick that began at `now`. That is half a tick early:
/// a tick may come a bit sooner than the last one did, and the source would then wait for another.
/// Its charts count on a sample for each interval.
fn next_scrape(now: Instant, interval_secs: u32) -> Instant {
    now + Duration::from_secs(interval_secs.into()) - TICK / 2
}

impl ExternalSourcesCollector {
    pub fn new(store: Arc<SourceStore>) -> Self {
        Self {
            store,
            states: HashMap::new(),
            last_dir_poll: Instant::now() - DIR_POLL_INTERVAL,
            failures: FailureLog::default(),
        }
    }

    fn scrape_source(
        spec: &SourceSpec,
        allow_remote_targets: bool,
        state: &mut SourceState,
        failures: &mut FailureLog,
    ) {
        let now = Timestamp::now();
        let source_label = format!("sources.d/{}.toml", spec.id);

        if !spec.enabled {
            // Nothing is measured while it is off, so its charts start over.
            state.prev_counters.clear();
            state.history.clear();
            state.last_reading = SourceReading {
                id: spec.id.clone(),
                name: spec.name.clone(),
                preset: spec.preset.clone(),
                url: spec.url.clone(),
                interval_secs: spec.interval_secs,
                health: SourceHealth::Disabled,
                metrics: Vec::new(),
            };
            return;
        }

        let response = match http::fetch(&spec.url, allow_remote_targets) {
            Ok(resp) if (200..300).contains(&resp.status) => resp,
            Ok(resp) => {
                let reason = format!("HTTP {}", resp.status);
                failures.add(
                    spec.name.clone(),
                    source_label,
                    FailureCause::Other(reason.clone()),
                );
                let metrics = state.miss();
                state.last_reading = SourceReading {
                    id: spec.id.clone(),
                    name: spec.name.clone(),
                    preset: spec.preset.clone(),
                    url: spec.url.clone(),
                    interval_secs: spec.interval_secs,
                    health: SourceHealth::Down {
                        scraped_at: now,
                        reason,
                    },
                    metrics,
                };
                return;
            }
            Err(err) => {
                failures.add(
                    spec.name.clone(),
                    source_label,
                    FailureCause::Other(err.clone()),
                );
                let metrics = state.miss();
                state.last_reading = SourceReading {
                    id: spec.id.clone(),
                    name: spec.name.clone(),
                    preset: spec.preset.clone(),
                    url: spec.url.clone(),
                    interval_secs: spec.interval_secs,
                    health: SourceHealth::Down {
                        scraped_at: now,
                        reason: err,
                    },
                    metrics,
                };
                return;
            }
        };

        let parsed = prometheus::parse(&response.body, &spec.include, spec.max_series as usize);
        let mut metrics = Vec::with_capacity(parsed.samples.len());
        let mut seen_keys = HashSet::with_capacity(parsed.samples.len());

        for sample in parsed.samples {
            let key = (sample.name.clone(), sample.labels.clone());
            seen_keys.insert(key.clone());

            let rate = if sample.kind == MetricKind::Counter {
                let prev = state.prev_counters.insert(key.clone(), (now, sample.value));
                prev.and_then(|(prev_at, prev_val)| {
                    let dt = now.since(prev_at).as_secs_f64();
                    if dt > 0.0 && sample.value >= prev_val {
                        Some((sample.value - prev_val) / dt)
                    } else {
                        // Counter reset or clock jumped backwards.
                        None
                    }
                })
            } else {
                None
            };

            let mut metric = SourceMetric {
                name: sample.name,
                help: sample.help,
                kind: sample.kind,
                labels: sample.labels,
                value: Some(sample.value),
                rate,
                history: [].into(),
                history_end: 0,
            };

            let (buf, end) = state.history.entry(key).or_default();
            push_sample(buf, end, metric.plot_value());
            metric.history_end = *end;
            metric.history = buf.clone().into();
            metrics.push(metric);
        }

        state.prev_counters.retain(|key, _| seen_keys.contains(key));
        state.history.retain(|key, _| seen_keys.contains(key));

        state.last_reading = SourceReading {
            id: spec.id.clone(),
            name: spec.name.clone(),
            preset: spec.preset.clone(),
            url: spec.url.clone(),
            interval_secs: spec.interval_secs,
            health: SourceHealth::Up {
                scraped_at: now,
                latency_ms: response.latency_ms,
                truncated: parsed.truncated,
            },
            metrics,
        };
    }
}

impl LoadFailure for ExternalSourcesCollector {
    fn load_failures(&self) -> Vec<Failure> {
        self.failures.failures().to_vec()
    }
}

impl Collector for ExternalSourcesCollector {
    type Output = ExternalSourcesSnapshot;

    fn interval(&self) -> Duration {
        TICK
    }

    fn collect(&mut self) -> ExternalSourcesSnapshot {
        self.failures.clear();
        let now_instant = Instant::now();
        if now_instant.duration_since(self.last_dir_poll) >= DIR_POLL_INTERVAL {
            self.store.maybe_reload_if_dir_changed();
            self.last_dir_poll = now_instant;
        }

        let (specs, broken, _generation, dirty_ids) = self.store.snapshot_for_collector();
        for file in broken {
            self.failures.add(
                format!("Source file {}", file.filename),
                format!("sources.d/{}", file.filename),
                FailureCause::Other(file.error),
            );
        }

        let active_ids: HashSet<&str> = specs.iter().map(|s| s.id.as_str()).collect();
        self.states.retain(|id, _| active_ids.contains(id.as_str()));

        let allow_remote = self.store.allow_remote_targets();
        let mut readings = Vec::with_capacity(specs.len());

        for spec in specs {
            let is_dirty = dirty_ids.contains(&spec.id);
            let state = self
                .states
                .entry(spec.id.clone())
                .or_insert_with(|| SourceState {
                    next_scrape: now_instant,
                    last_reading: SourceReading {
                        id: spec.id.clone(),
                        name: spec.name.clone(),
                        preset: spec.preset.clone(),
                        url: spec.url.clone(),
                        interval_secs: spec.interval_secs,
                        health: if spec.enabled {
                            SourceHealth::Down {
                                scraped_at: Timestamp::now(),
                                reason: "waiting for first scrape".into(),
                            }
                        } else {
                            SourceHealth::Disabled
                        },
                        metrics: Vec::new(),
                    },
                    prev_counters: HashMap::new(),
                    history: HashMap::new(),
                });

            if is_dirty {
                state.prev_counters.clear();
                state.next_scrape = now_instant;
            }

            if now_instant >= state.next_scrape {
                Self::scrape_source(&spec, allow_remote, state, &mut self.failures);
                state.next_scrape = next_scrape(now_instant, spec.interval_secs);
            } else {
                // Report previous failure while waiting for next scrape interval.
                if let SourceHealth::Down { reason, .. } = &state.last_reading.health {
                    self.failures.add(
                        spec.name.clone(),
                        format!("sources.d/{}.toml", spec.id),
                        FailureCause::Other(reason.clone()),
                    );
                }
            }

            readings.push(state.last_reading.clone());
        }

        ExternalSourcesSnapshot { sources: readings }
    }
}

#[cfg(test)]
mod tests {
    use std::{
        io::{Read, Write},
        net::TcpListener,
        sync::atomic::{AtomicU64, Ordering},
        thread,
    };

    use super::*;

    fn spawn_counter_server(counter: Arc<AtomicU64>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut stream = stream;
                let mut buf = [0u8; 512];
                let _ = stream.read(&mut buf);
                let val = counter.load(Ordering::Relaxed);
                let body = format!(
                    "# TYPE app_requests_total counter\napp_requests_total {val}\n# TYPE app_up gauge\napp_up 1\n"
                );
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.flush();
            }
        });
        format!("http://{addr}/metrics")
    }

    #[test]
    fn a_tick_that_comes_early_does_not_skip_a_scrape() {
        let now = Instant::now();
        let jitter = Duration::from_millis(100);
        for interval in [1, 5, 30] {
            let due = next_scrape(now, interval);
            let tick = |count| now + TICK * count;
            assert!(tick(interval) - jitter >= due, "every {interval} s");
            assert!(tick(interval - 1) + jitter < due, "every {interval} s");
        }
    }

    #[test]
    fn computes_counter_rate_handles_reset_and_hot_reloads() {
        let dir = tempfile::tempdir().unwrap();
        let store = SourceStore::open(dir.path().to_path_buf(), false, false);
        let counter = Arc::new(AtomicU64::new(100));
        let url = spawn_counter_server(counter.clone());

        store
            .upsert(
                None,
                SourceSpec {
                    id: "api".into(),
                    name: "API".into(),
                    preset: Some("custom".into()),
                    url,
                    interval_secs: 1,
                    enabled: true,
                    include: vec![],
                    max_series: 50,
                    widgets: Vec::new(),
                },
            )
            .unwrap();

        let mut collector = ExternalSourcesCollector::new(store.clone());
        let first = collector.collect();
        assert_eq!(first.sources.len(), 1);
        assert!(matches!(first.sources[0].health, SourceHealth::Up { .. }));
        assert_eq!(first.sources[0].metrics[0].value, Some(100.0));
        assert_eq!(first.sources[0].metrics[0].rate, None);
        assert_eq!(*first.sources[0].metrics[0].history, [None]);

        // Advance counter and force next scrape.
        thread::sleep(Duration::from_millis(50));
        counter.store(110, Ordering::Relaxed);
        collector.states.get_mut("api").unwrap().next_scrape = Instant::now();
        let second = collector.collect();
        assert!(second.sources[0].metrics[0].rate.unwrap() > 0.0);

        // Simulate counter reset.
        thread::sleep(Duration::from_millis(50));
        counter.store(5, Ordering::Relaxed);
        collector.states.get_mut("api").unwrap().next_scrape = Instant::now();
        let reset = collector.collect();
        assert_eq!(reset.sources[0].metrics[0].rate, None);

        // While it is down, its charts stay and have a gap.
        let mut spec = store.list().sources.remove(0);
        let working = spec.spec.url.clone();
        for (url, is_up) in [("http://127.0.0.1:1/metrics", false), (&working, true)] {
            spec.spec.url = url.to_owned();
            spec.content_hash = store
                .upsert(Some(&spec.content_hash), spec.spec.clone())
                .unwrap();
            let reading = collector.collect().sources.remove(0);
            assert_eq!(matches!(reading.health, SourceHealth::Up { .. }), is_up);
            let gauge = &reading.metrics[1];
            assert_eq!(gauge.value.is_some(), is_up);
            assert_eq!(gauge.history.last().unwrap().is_some(), is_up);
            assert!(gauge.has_history());
        }

        // Switched off, it measures nothing, and its charts start over once it is on again.
        for (enabled, expected) in [(false, None), (true, Some(1))] {
            spec.spec.enabled = enabled;
            spec.content_hash = store
                .upsert(Some(&spec.content_hash), spec.spec.clone())
                .unwrap();
            let reading = collector.collect().sources.remove(0);
            assert_eq!(reading.health == SourceHealth::Disabled, !enabled);
            let samples = reading.metrics.first().map(|metric| metric.history.len());
            assert_eq!(samples, expected);
        }

        // Delete removes source immediately on next collect.
        store.delete("api").unwrap();
        let empty = collector.collect();
        assert!(empty.sources.is_empty());
    }
}
