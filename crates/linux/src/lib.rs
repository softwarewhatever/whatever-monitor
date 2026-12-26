//! Collectors that read the Linux `/proc` and `/sys` filesystems directly, or ask a service, and what
//! else the app asks of the desktop.

mod app;
mod company;
mod cpu;
mod disk;
mod docker;
mod gpu;
mod hardware;
mod memory;
mod memory_activity;
mod memory_hardware;
mod network;
mod pcie;
mod pressure;
mod process;
mod process_control;
mod sleep;
mod ssd;
mod stat;
mod sysfs;
mod system;
mod traffic_history;
mod wallpaper;

pub use app::{AppCollector, control_app};
pub use cpu::CpuCollector;
pub use disk::DiskCollector;
pub use docker::{DockerCollector, resume_container, run_image, start_container, stop_containers};
pub use gpu::GpuCollector;
pub use memory::MemoryCollector;
pub use network::NetworkCollector;
pub use process::ProcessCollector;
pub use process_control::{ControlFailure, ProcessAction, Reach, control_process};
pub use ssd::SsdCollector;
pub use system::SystemCollector;
pub use traffic_history::TrafficHistoryCollector;
pub use wallpaper::wallpaper;
