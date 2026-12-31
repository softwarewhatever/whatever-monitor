//! Collectors that read the Linux `/proc` and `/sys` filesystems directly, or ask a service, and what
//! else the app asks of the desktop.

mod app;
mod company;
mod control;
mod cpu;
mod disk;
mod docker;
mod gpu;
mod hardware;
mod memory;
mod memory_activity;
mod memory_hardware;
mod network;
mod pci_ids;
mod pcie;
mod power;
mod pressure;
mod process;
mod process_control;
mod sleep;
mod ssd;
mod stat;
mod sysfs;
mod system;
mod theme;
mod traffic_history;
mod wallpaper;
mod xdg;

pub use app::AppCollector;
pub use control::Controller;
pub use cpu::CpuCollector;
pub use disk::DiskCollector;
pub use docker::DockerCollector;
pub use gpu::GpuCollector;
pub use memory::MemoryCollector;
pub use network::NetworkCollector;
pub use process::ProcessCollector;
pub use ssd::SsdCollector;
pub use system::SystemCollector;
pub use theme::follow_desktop_theme;
pub use traffic_history::TrafficHistoryCollector;
pub use wallpaper::wallpaper;
