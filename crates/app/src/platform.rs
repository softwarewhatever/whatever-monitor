//! The collectors that exist for several platforms. Each platform has its own crate with the same
//! names in it, and which one is used is decided here, when the app is compiled.

#[cfg(target_os = "linux")]
pub use monitor_linux::{NetworkCollector, TrafficHistoryCollector};
#[cfg(windows)]
pub use monitor_windows::{NetworkCollector, TrafficHistoryCollector};
