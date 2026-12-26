use std::thread::sleep;

use monitor_core::Collector;
use monitor_linux::{
    AppCollector, CpuCollector, DiskCollector, DockerCollector, GpuCollector, MemoryCollector,
    NetworkCollector, ProcessCollector, SsdCollector, SystemCollector,
};

/// Run it with `--ignored --nocapture` to see what this machine does not offer.
#[test]
#[ignore = "depends on the machine"]
fn shows_what_this_machine_cannot_load() {
    fn show(name: &str, mut collector: impl Collector) {
        // Some things are only known from the second sample on.
        for _ in 0..2 {
            collector.collect();
            sleep(collector.interval());
        }
        println!("{name}:");
        for failure in collector.load_failures() {
            println!(
                "  {}: {:?} ({})",
                failure.what, failure.cause, failure.source
            );
        }
    }
    show("CPU", CpuCollector::new());
    show("Memory", MemoryCollector::new());
    show("GPU", GpuCollector::new());
    show("Disks", DiskCollector::new());
    show("SSDs", SsdCollector::new());
    show("Network", NetworkCollector::new());
    show("System", SystemCollector::new());
    show("Apps", AppCollector::new());
    show("Processes", ProcessCollector::new());
    show("Docker", DockerCollector::new());
}
