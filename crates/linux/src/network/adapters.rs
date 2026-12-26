//! The adapters, and how much goes through each.

use std::{
    fs,
    path::{Path, PathBuf},
    sync::Arc,
    time::Instant,
};

use monitor_core::{
    AdapterKind, Failure, FailureCause, FailureLog, NetworkAdapter, NetworkAdapterInfo,
    NetworkTotal, Step, TrafficChart, TrafficMeter,
};

use super::readings::{ConnectionAdapter, LinkSpeedAdapter};
use crate::{company, disk::drives::text, sysfs::Attribute};

const ADAPTERS: &str = "sys/class/net";
/// What udev knows about each device.
const UDEV: &str = "run/udev/data";

pub(super) struct Adapters {
    root: PathBuf,
    known: Vec<Adapter>,
}

struct Adapter {
    /// Never used again until the machine restarts.
    index: u32,
    info: Arc<NetworkAdapterInfo>,
    path: PathBuf,
    received: Attribute,
    sent: Attribute,
    meter: TrafficMeter,
    /// Of what is read only once.
    failures: FailureLog,
}

impl Adapters {
    /// `root` is "/", except in tests.
    pub(super) fn new(root: &Path) -> Self {
        Self {
            root: root.to_owned(),
            known: Vec::new(),
        }
    }

    pub(super) fn lasting_failures(&self) -> impl Iterator<Item = &Failure> {
        let adapters = self.known.iter();
        adapters.flat_map(|adapter| adapter.failures.failures())
    }

    /// The addresses are left out.
    pub(super) fn sample(
        &mut self,
        step: Step,
        now: Instant,
        failures: &mut FailureLog,
    ) -> Vec<NetworkAdapter> {
        self.refresh(failures);
        let adapters = self.known.iter_mut();
        adapters
            .filter_map(|adapter| adapter.sample(step, now, failures))
            .collect()
    }

    /// Forgets the adapters that are gone, and opens the new ones.
    fn refresh(&mut self, failures: &mut FailureLog) {
        let folder = self.root.join(ADAPTERS);
        let entries = fs::read_dir(&folder).map_err(FailureCause::from);
        let entries = failures.load("Adapters", folder.display().to_string(), entries);
        let mut known = std::mem::take(&mut self.known);
        for entry in entries.into_iter().flatten().flatten() {
            let path = entry.path();
            let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            // It may be gone already. A few files in this folder are not adapters.
            let index = text(&path, "ifindex").ok().and_then(|it| it.parse().ok());
            let Some(index) = index else {
                continue;
            };
            let is_same = |adapter: &Adapter| adapter.index == index && adapter.info.name == name;
            if let Some(position) = known.iter().position(is_same) {
                self.known.push(known.swap_remove(position));
            } else if !is_loopback(&path) {
                self.known
                    .push(Adapter::open(&self.root, &path, name, index));
            }
        }
        self.known.sort_by_key(|adapter| {
            let kind = adapter.info.kind;
            let order = AdapterKind::ALL.iter().position(|other| *other == kind);
            (order, adapter.info.name.clone())
        });
    }
}

fn is_loopback(path: &Path) -> bool {
    text(path, "type").as_deref() == Ok("772")
}

impl Adapter {
    fn open(root: &Path, path: &Path, name: &str, index: u32) -> Self {
        let mut failures = FailureLog::default();
        let kind = find_kind(path);
        let is_real = path.join("device").exists();
        let model = is_real
            .then(|| {
                let file = root.join(UDEV).join(format!("n{index}"));
                let model = fs::read_to_string(&file)
                    .map_err(FailureCause::from)
                    .and_then(|text| find_model(&text).ok_or(FailureCause::Missing));
                let source = file.display().to_string();
                failures.load(format!("Model of {name}"), source, model)
            })
            .flatten();
        if kind == AdapterKind::Wireless {
            let what = format!("Speed of {name}");
            failures.add(what, "nl80211", FailureCause::Unsupported);
        }
        Self {
            index,
            info: Arc::new(NetworkAdapterInfo {
                name: name.to_owned(),
                model,
                kind,
            }),
            path: path.to_owned(),
            received: Attribute::open(path.join("statistics/rx_bytes")),
            sent: Attribute::open(path.join("statistics/tx_bytes")),
            meter: TrafficMeter::default(),
            failures,
        }
    }

    /// `None` if it has just disappeared.
    fn sample(
        &mut self,
        step: Step,
        now: Instant,
        failures: &mut FailureLog,
    ) -> Option<NetworkAdapter> {
        let name = &self.info.name;
        let state = text(&self.path, "operstate").ok()?;
        let connected = ConnectionAdapter {
            state: &state,
            carrier: text(&self.path, "carrier").ok().as_deref(),
        }
        .is_connected();
        let mut count = |what: &str, file: &Attribute| {
            file.load(format!("{what} by {name}"), file.number(), failures)
        };
        let received = count("Bytes received", &self.received);
        let sent = count("Bytes sent", &self.sent);
        let total = received
            .zip(sent)
            .map(|(received, sent)| NetworkTotal { received, sent });
        // Only a cable has one speed, and only while it is plugged in.
        let has_speed = connected && self.info.kind == AdapterKind::Wired;
        let link_mbps = has_speed
            .then(|| {
                let speed = text(&self.path, "speed")
                    .and_then(|speed| LinkSpeedAdapter { speed: &speed }.mbps());
                let source = self.path.join("speed").display().to_string();
                failures.load(format!("Speed of {name}"), source, speed)
            })
            .flatten();
        Some(NetworkAdapter {
            info: self.info.clone(),
            connected,
            link_mbps,
            addresses: Vec::new(),
            rates: self.meter.sample(step, now, total),
            total,
            chart: TrafficChart::default(),
        })
    }
}

fn find_kind(path: &Path) -> AdapterKind {
    let has = |file: &str| path.join(file).exists();
    let uevent = fs::read_to_string(path.join("uevent")).unwrap_or_default();
    let is = |kind: &str| {
        let mut kinds = uevent
            .lines()
            .filter_map(|line| line.strip_prefix("DEVTYPE="));
        kinds.any(|other| other == kind)
    };
    // The numbers are those of Linux for PPP, and for one that carries bare IP packets.
    let is_tunnel = matches!(text(path, "type").as_deref(), Ok("512" | "65534"));
    if has("bridge") {
        AdapterKind::Bridge
    } else if has("wireless") || has("phy80211") || is("wlan") {
        AdapterKind::Wireless
    } else if is("wwan") {
        AdapterKind::Mobile
    } else if has("device") {
        AdapterKind::Wired
    } else if is_tunnel || is("wireguard") {
        AdapterKind::Tunnel
    } else {
        AdapterKind::Virtual
    }
}

/// From what udev found in its list of hardware, or else what the adapter calls itself.
fn find_model(properties: &str) -> Option<String> {
    let property = |key: &str| {
        let mut properties = properties
            .lines()
            .filter_map(|line| line.strip_prefix("E:")?.split_once('='));
        let (_, value) = properties.find(|(name, _)| *name == key)?;
        (!value.is_empty()).then_some(value)
    };
    let Some(model) = property("ID_MODEL_FROM_DATABASE") else {
        return Some(property("ID_MODEL")?.replace('_', " "));
    };
    // "RTL8111 PCI Express Gigabit Ethernet Controller": what follows is clear from the rest.
    let model = model.split(" PCI Express").next().unwrap_or(model);
    Some(match property("ID_VENDOR_FROM_DATABASE") {
        Some(vendor) => format!("{} {model}", company::short_name(vendor)),
        None => model.to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use monitor_core::NetworkRates;

    use super::*;
    use crate::sysfs::testing::write;

    /// Adds an adapter that has received and sent nothing.
    fn add(root: &Path, name: &str, index: &str, files: &[(&str, &str)]) {
        let path = root.join(ADAPTERS).join(name);
        write(
            &path,
            &[
                ("ifindex", index),
                ("type", "1"),
                ("operstate", "up"),
                ("uevent", ""),
                ("statistics/rx_bytes", "0"),
                ("statistics/tx_bytes", "0"),
            ],
        );
        write(&path, files);
    }

    #[test]
    fn describes_every_adapter_with_the_real_ones_first() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        add(root, "lo", "1", &[("type", "772")]);
        add(
            root,
            "docker0",
            "2",
            &[("bridge/x", ""), ("operstate", "down")],
        );
        add(root, "enp34s0", "3", &[("device/x", ""), ("speed", "1000")]);
        add(root, "veth1", "4", &[("speed", "10000")]);
        let tunnel = [
            ("type", "65534"),
            ("operstate", "unknown"),
            ("carrier", "1"),
        ];
        add(root, "tailscale0", "5", &tunnel);
        add(root, "wlp1s0", "6", &[("device/x", ""), ("wireless/x", "")]);
        write(
            &root.join(UDEV),
            &[(
                "n3",
                "I:1\nE:ID_VENDOR_FROM_DATABASE=Realtek Semiconductor Co., Ltd.\n\
                 E:ID_MODEL_FROM_DATABASE=RTL8111 PCI Express Gigabit Ethernet Controller",
            )],
        );
        fs::write(root.join(ADAPTERS).join("bonding_masters"), "").unwrap();

        let mut adapters = Adapters::new(root);
        let mut failures = FailureLog::default();
        let found = adapters.sample(Step::Baseline, Instant::now(), &mut failures);
        let kinds: Vec<_> = found
            .iter()
            .map(|it| (&*it.info.name, it.info.kind, it.connected, it.link_mbps))
            .collect();
        let expected = [
            ("enp34s0", AdapterKind::Wired, true, Some(1000)),
            ("wlp1s0", AdapterKind::Wireless, true, None),
            ("tailscale0", AdapterKind::Tunnel, true, None),
            ("docker0", AdapterKind::Bridge, false, None),
            ("veth1", AdapterKind::Virtual, true, None),
        ];
        assert_eq!(kinds, expected);
        assert_eq!(found[0].info.model.as_deref(), Some("Realtek RTL8111"));
        assert_eq!(failures.failures(), []);
        let lasting: Vec<_> = adapters.lasting_failures().map(|it| &*it.what).collect();
        assert_eq!(lasting, ["Model of wlp1s0", "Speed of wlp1s0"]);
    }

    #[test]
    fn measures_what_goes_through_an_adapter() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        add(root, "eth0", "1", &[]);
        let mut adapters = Adapters::new(root);
        let start = Instant::now();
        let mut rates = |step, seconds| {
            let now = start + Duration::from_secs(seconds);
            let mut found = adapters.sample(step, now, &mut FailureLog::default());
            found.remove(0).rates
        };
        let count = |received: &str, sent: &str| {
            let files = [
                ("statistics/rx_bytes", received),
                ("statistics/tx_bytes", sent),
            ];
            write(&root.join(ADAPTERS).join("eth0"), &files);
        };
        assert_eq!(rates(Step::Baseline, 0), None);
        count("2000", "400");
        let expected = Some(NetworkRates {
            received: 1000,
            sent: 200,
        });
        assert_eq!(rates(Step::Delta, 2), expected);
        assert_eq!(rates(Step::TooSoon, 2), expected);
        count("0", "400");
        assert_eq!(rates(Step::Delta, 3), Some(NetworkRates::default()));
        assert_eq!(rates(Step::Baseline, 60), None, "it was paused");
    }

    #[test]
    fn an_adapter_calls_itself_something_if_udev_does_not_know_it() {
        let model = |text| find_model(text);
        assert_eq!(model("E:ID_MODEL=USB_LAN").as_deref(), Some("USB LAN"));
        assert_eq!(model("E:ID_NET_DRIVER=tun"), None);
    }
}
