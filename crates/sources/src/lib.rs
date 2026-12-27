//! Zero-GPUI, zero-tokio external Prometheus source scraper and per-file `sources.d/` store.

mod collector;
mod http;
mod prometheus;
mod store;

pub use collector::ExternalSourcesCollector;
pub use store::{SourceStore, default_agent_sources_dir, default_local_sources_dir};
