//! Collectors that ask Windows. They have the same names and give the same snapshots as those of
//! `monitor-linux`, so the app only chooses between the two crates when it is compiled.
//!
//! On other systems there is nothing here but the adapters in `readings`, for their tests.

#[cfg(windows)]
mod interfaces;
#[cfg(windows)]
mod network;
#[cfg(any(windows, test))]
mod readings;
#[cfg(windows)]
mod traffic_history;

#[cfg(windows)]
pub use network::NetworkCollector;
#[cfg(windows)]
pub use traffic_history::TrafficHistoryCollector;
