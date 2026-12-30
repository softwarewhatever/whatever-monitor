//! Where the readings of a block come from, and what they are called.

use std::{collections::BTreeMap, sync::Arc};

use gpui::{App, Context, SharedString};
use monitor_core::{
    CpuSnapshot, DiskSnapshot, ExternalSourcesSnapshot, GpuSnapshot, MemoryMetric, MemorySnapshot,
    Recordable, SensorSamples, SourceMetric, SourceReading, SsdSnapshot,
};

use crate::{
    backend::ConnectionState,
    board::{Block, Line, Reading, Scale},
    config::{AppConfig, LOCAL_SERVER_ID, LOCAL_SERVER_NAME, ServersConfig},
    format,
    hub::{ChartClock, Hub, TopicSubscription},
    layout::Page,
    servers::ServerManager,
    time_machine::TimeMachine,
    views::{
        amount,
        chart::{Measured, Plotted, TEMPERATURE},
        power::POWER,
        source_chart::{self, Named},
        status,
    },
};

/// What is measured on several machines, each with its own hub. Machines without a connection have
/// one too, but those that are not configured, or not within reach, do not.
#[derive(Default)]
pub struct Sources {
    /// By their IDs.
    machines: BTreeMap<String, Machine>,
}

/// Subscriptions to the topics that some readings of a machine need, and to no others.
pub struct Machine {
    hub: Hub,
    cpu: Option<TopicSubscription<CpuSnapshot>>,
    memory: Option<TopicSubscription<MemorySnapshot>>,
    gpus: Option<TopicSubscription<GpuSnapshot>>,
    disks: Option<TopicSubscription<DiskSnapshot>>,
    ssds: Option<TopicSubscription<SsdSnapshot>>,
    external: Option<TopicSubscription<ExternalSourcesSnapshot>>,
}

/// Which snapshot of a topic is needed.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Charts {
    /// With the charts to be shown.
    Shown,
    /// As it was measured, so that the last sample is the current value.
    Plain,
}

fn snapshot<T: Recordable>(
    topic: &Option<TopicSubscription<T>>,
    charts: Charts,
    cx: &App,
) -> Option<(Arc<T>, ChartClock)> {
    let topic = topic.as_ref()?;
    let snapshot = match charts {
        Charts::Shown => topic.latest(cx)?,
        Charts::Plain => topic.plain(cx)?,
    };
    Some((snapshot, topic.clock(cx)))
}

fn latest<T: Recordable>(topic: &Option<TopicSubscription<T>>, cx: &App) -> Option<Arc<T>> {
    topic.as_ref()?.latest(cx)
}

impl Sources {
    /// Subscribes to everything that a block could show, of every machine within reach. Run it again
    /// whenever the [`ServerManager`] notifies, like [`Self::follow`].
    pub fn follow_all(&mut self, cx: &mut Context<impl Sized + 'static>) {
        let servers = cx.global::<AppConfig>().servers.all();
        let wanted = servers.into_iter().map(|entry| (entry.id, None));
        self.subscribe(wanted.collect(), cx);
    }

    /// Subscribes to what `block` shows, and ends the other subscriptions.
    pub fn follow(&mut self, block: Option<&Block>, cx: &mut Context<impl Sized + 'static>) {
        let mut wanted: BTreeMap<String, Option<Vec<Reading>>> = BTreeMap::new();
        for line in block.map_or(&[][..], Block::lines) {
            let readings = wanted.entry(line.machine.clone());
            let readings = readings.or_insert_with(|| Some(Vec::new()));
            readings
                .iter_mut()
                .for_each(|it| it.push(line.reading.clone()));
        }
        self.subscribe(wanted, cx);
    }

    /// `wanted` has the readings needed of each machine, or `None` for all there are.
    fn subscribe(
        &mut self,
        wanted: BTreeMap<String, Option<Vec<Reading>>>,
        cx: &mut Context<impl Sized + 'static>,
    ) {
        self.machines.retain(|id, _| wanted.contains_key(id));
        let manager = ServerManager::global(cx);
        for (id, readings) in wanted {
            let Some(hub) = manager.read(cx).hub(&id).cloned() else {
                self.machines.remove(&id);
                continue;
            };
            // After it was removed and added again, it has another one.
            let machine = match self.machines.remove(&id) {
                Some(machine) if machine.hub.is_same(&hub) => machine,
                _ => Machine::new(hub),
            };
            let machine = self.machines.entry(id).or_insert(machine);
            machine.follow(readings.as_deref(), cx);
        }
    }

    pub fn machine(&self, id: &str) -> Option<&Machine> {
        self.machines.get(id)
    }

    /// `None` if there are no samples of it, such as those of a device that is not there. From 0 to
    /// 100, except for those of a source.
    pub fn measured(&self, line: &Line, cx: &App) -> Option<Measured> {
        let measured = self
            .machine(&line.machine)?
            .measured(&line.reading, Charts::Shown, cx)?;
        Some(Measured {
            // Each machine sends its samples when it wants.
            track: format!("{} {}", line.machine, measured.track).into(),
            ..measured
        })
    }

    /// The latest value, in its unit.
    pub fn latest(&self, line: &Line, cx: &App) -> SharedString {
        let machine = self.machine(&line.machine);
        format::or_dash(machine.and_then(|machine| machine.latest(&line.reading, cx)))
    }

    /// The latest value of a metric that has no unit.
    pub fn value(&self, line: &Line, cx: &App) -> Option<f32> {
        let machine = self.machine(&line.machine)?;
        let value = machine.find(&line.reading, Charts::Plain, cx, |_, metric| {
            metric.plot_value()
        });
        value.flatten().filter(|_| machine.is_current(cx))
    }

    /// What each line of a block is called in its legend. Its machine is only named if there are
    /// several.
    pub fn names(&self, block: &Block, cx: &App) -> Vec<SharedString> {
        let names = self.names_apart(block, cx).into_iter();
        names
            .map(|(place, name)| match place.is_empty() {
                true => name,
                false => format!("{place} · {name}").into(),
            })
            .collect()
    }

    /// Like [`Self::names`], with the machine and the source of each line apart, if there are several
    /// of them.
    pub fn names_apart(&self, block: &Block, cx: &App) -> Vec<(SharedString, SharedString)> {
        let lines = block.lines();
        let snapshots: Vec<_> = lines
            .iter()
            .map(|line| self.machine(&line.machine)?.external(cx))
            .collect();
        let of_sources: Vec<Option<Named>> = lines
            .iter()
            .zip(&snapshots)
            .map(|(line, snapshot)| {
                let sources = snapshot.as_ref().map_or(&[][..], |it| &it.sources);
                named(&line.reading, sources)
            })
            .collect();
        // What tells those of sources apart, whatever else is in the block.
        let known = || of_sources.iter().flatten();
        let without_source = known().map(|it| Named { source: "", ..*it });
        let mut apart = source_chart::names(&without_source.collect::<Vec<_>>()).into_iter();
        let is_heat = |line: &Line| line.reading.scale() == Scale::Celsius;
        let is_only_heat = lines.iter().all(is_heat);
        let has_others = known().count() < lines.len();
        let has_machines = lines.iter().any(|line| line.machine != lines[0].machine);
        let first_source = known().next().map(|it| it.source);
        let has_sources = has_others || known().any(|it| Some(it.source) != first_source);
        let servers = &cx.global::<AppConfig>().servers;
        let name = |(line, source): (&Line, &Option<Named>)| {
            let name: SharedString = match source {
                Some(_) => apart.next().unwrap_or_default().into(),
                // "CPU" is what its usage is called.
                None if is_heat(line) && !is_only_heat => {
                    format!("{} temperature", self.name(line, cx)).into()
                }
                None => self.name(line, cx),
            };
            let machine = has_machines.then(|| machine_name(&line.machine, servers));
            let source = source.as_ref().filter(|_| has_sources);
            let place = machine
                .into_iter()
                .chain(source.map(|it| it.source.to_owned()));
            let place: Vec<_> = place.collect();
            (place.join(" · ").into(), name)
        };
        lines.iter().zip(&of_sources).map(name).collect()
    }

    /// What a reading is called next to those of anything else on its machine.
    pub fn name(&self, line: &Line, cx: &App) -> SharedString {
        name(self.machine(&line.machine), &line.reading, cx)
    }
}

impl Machine {
    fn new(hub: Hub) -> Self {
        Self {
            hub,
            cpu: None,
            memory: None,
            gpus: None,
            disks: None,
            ssds: None,
            external: None,
        }
    }

    /// Subscribes to what `readings` need, or to everything, and ends the other subscriptions.
    fn follow(&mut self, readings: Option<&[Reading]>, cx: &mut Context<impl Sized + 'static>) {
        fn need<T: Recordable>(
            topic: &mut Option<TopicSubscription<T>>,
            is_needed: bool,
            hub: &Hub,
            cx: &mut Context<impl Sized + 'static>,
        ) {
            if !is_needed {
                *topic = None;
            } else if topic.is_none() {
                *topic = hub.try_subscribe(cx);
            }
        }
        let is_needed =
            |topic: fn(&Reading) -> bool| readings.is_none_or(|it| it.iter().any(topic));
        use Reading::*;
        let hub = &self.hub;
        let cpu = is_needed(|it| matches!(it, Cpu | Core { .. } | CpuTemperature | CpuPower));
        need(&mut self.cpu, cpu, hub, cx);
        let memory = is_needed(|it| matches!(it, Memory { .. } | MemoryPower));
        need(&mut self.memory, memory, hub, cx);
        let gpus =
            is_needed(|it| matches!(it, Gpu { .. } | GpuTemperature { .. } | GpuPower { .. }));
        need(&mut self.gpus, gpus, hub, cx);
        let disks = is_needed(|it| matches!(it, Disk { .. }));
        need(&mut self.disks, disks, hub, cx);
        let ssds = is_needed(|it| matches!(it, DiskTemperature { .. }));
        need(&mut self.ssds, ssds, hub, cx);
        let external = is_needed(|it| matches!(it, Source { .. }));
        need(&mut self.external, external, hub, cx);
    }

    /// Whether the latest snapshots are of the moment being shown. Without a connection, they are of
    /// when it was lost.
    fn is_current(&self, cx: &App) -> bool {
        TimeMachine::global(cx).read(cx).moment().is_some()
            || self.hub.connection_state(cx) == ConnectionState::Connected
    }

    pub fn cpu(&self, cx: &App) -> Option<Arc<CpuSnapshot>> {
        latest(&self.cpu, cx)
    }

    pub fn memory(&self, cx: &App) -> Option<Arc<MemorySnapshot>> {
        latest(&self.memory, cx)
    }

    pub fn gpus(&self, cx: &App) -> Option<Arc<GpuSnapshot>> {
        latest(&self.gpus, cx)
    }

    pub fn disks(&self, cx: &App) -> Option<Arc<DiskSnapshot>> {
        latest(&self.disks, cx)
    }

    pub fn ssds(&self, cx: &App) -> Option<Arc<SsdSnapshot>> {
        latest(&self.ssds, cx)
    }

    pub fn external(&self, cx: &App) -> Option<Arc<ExternalSourcesSnapshot>> {
        latest(&self.external, cx)
    }

    /// Of a source, `metric` and `labels`, if it is there.
    fn find<T>(
        &self,
        reading: &Reading,
        charts: Charts,
        cx: &App,
        found: impl FnOnce(&SourceReading, &SourceMetric) -> T,
    ) -> Option<T> {
        let Reading::Source {
            source,
            metric,
            labels,
            ..
        } = reading
        else {
            return None;
        };
        let (snapshot, _) = snapshot(&self.external, charts, cx)?;
        let source = snapshot.sources.iter().find(|it| it.id == *source)?;
        let mut metrics = source.metrics.iter();
        let metric = metrics.find(|it| it.name == *metric && it.labels == *labels)?;
        Some(found(source, metric))
    }

    fn measured(&self, reading: &Reading, charts: Charts, cx: &App) -> Option<Measured> {
        type Samples = Arc<[Option<f32>]>;
        let measured = |track: &'static str, samples: &Samples, end, clock: ChartClock| Measured {
            track: track.into(),
            samples: samples.clone(),
            end,
            seconds: clock.seconds(1),
            clock,
        };
        let sensor = |track, sensor: &SensorSamples, clock| {
            let is_known = sensor.is_known();
            is_known.then(|| measured(track, &sensor.samples, sensor.end, clock))
        };
        match reading {
            Reading::Cpu => {
                let (cpu, clock) = snapshot(&self.cpu, charts, cx)?;
                Some(measured("cpu", &cpu.history, cpu.history_end, clock))
            }
            Reading::Core { id } => {
                let (cpu, clock) = snapshot(&self.cpu, charts, cx)?;
                let core = cpu.core_history.iter().find(|core| core.id == *id)?;
                Some(measured("cpu", &core.samples, cpu.history_end, clock))
            }
            Reading::Memory { metric } => {
                let (memory, clock) = snapshot(&self.memory, charts, cx)?;
                let samples = memory.history.get(*metric)?;
                Some(measured("memory", samples, memory.history_end, clock))
            }
            Reading::Gpu { card, metric } => {
                let (gpus, clock) = snapshot(&self.gpus, charts, cx)?;
                let gpu = gpus.gpus.iter().find(|gpu| gpu.info.address == *card)?;
                let samples = gpu.history.get(*metric)?;
                Some(measured("gpu", samples, gpus.history_end, clock))
            }
            Reading::Disk { disk, metric } => {
                let (disks, clock) = snapshot(&self.disks, charts, cx)?;
                let disk = disks.disks.iter().find(|it| it.info.name == *disk)?;
                let samples = disk.history.get(*metric)?;
                Some(measured("disk", samples, disks.history_end, clock))
            }
            Reading::CpuTemperature => {
                let (cpu, clock) = snapshot(&self.cpu, charts, cx)?;
                sensor("cpu temperature", &cpu.temperatures, clock)
            }
            Reading::GpuTemperature { card } => {
                let (gpus, clock) = snapshot(&self.gpus, charts, cx)?;
                let gpu = gpus.gpus.iter().find(|gpu| gpu.info.address == *card)?;
                sensor("gpu temperature", &gpu.temperatures, clock)
            }
            Reading::DiskTemperature { disk } => {
                let (ssds, clock) = snapshot(&self.ssds, charts, cx)?;
                let ssd = ssds.ssds.iter().find(|ssd| ssd.info.name == *disk)?;
                let measured = sensor("ssd", &ssd.temperatures, clock)?;
                Some(Measured {
                    seconds: clock.seconds(SsdSnapshot::EVERY.as_secs() as usize),
                    ..measured
                })
            }
            Reading::CpuPower => {
                let (cpu, clock) = snapshot(&self.cpu, charts, cx)?;
                sensor("cpu power", &cpu.power, clock)
            }
            Reading::MemoryPower => {
                let (memory, clock) = snapshot(&self.memory, charts, cx)?;
                sensor("memory power", &memory.power, clock)
            }
            Reading::GpuPower { card } => {
                let (gpus, clock) = snapshot(&self.gpus, charts, cx)?;
                let gpu = gpus.gpus.iter().find(|gpu| gpu.info.address == *card)?;
                sensor("gpu power", &gpu.power, clock)
            }
            Reading::Source { .. } => {
                let clock = self.external.as_ref()?.clock(cx);
                self.find(reading, charts, cx, |source, metric| {
                    source_chart::measured(source, metric, &self.hub, clock, cx)
                })
            }
        }
    }

    fn latest(&self, reading: &Reading, cx: &App) -> Option<SharedString> {
        if !self.is_current(cx) {
            return None;
        }
        let latest = || self.measured(reading, Charts::Plain, cx)?.latest();
        match reading.scale() {
            Scale::Percent => Some(format::percent(latest(), 0)),
            Scale::Celsius => Some(format::celsius(latest())),
            Scale::Watts => Some(format::watts(latest())),
            Scale::Status => {
                let word = |value| if status::is_up(value) { "Up" } else { "Down" };
                Some(word(latest()?).into())
            }
            Scale::Amount { unit, .. } => {
                let found = self.find(reading, Charts::Plain, cx, |_, metric| {
                    let is_known = metric.plot_value().is_some();
                    is_known.then(|| amount::of_metric(metric, unit).into())
                });
                found.flatten()
            }
        }
    }

    fn card_name(&self, address: &str, cx: &App) -> Option<String> {
        let snapshot = self.gpus(cx)?;
        let gpu = snapshot.gpus.iter().find(|it| it.info.address == address)?;
        Some(if snapshot.gpus.len() == 1 {
            "GPU".into()
        } else {
            gpu.info.name.clone()
        })
    }
}

/// What a reading is called next to those of anything else. A device is only named if there are
/// several, or if it is not there.
pub fn name(machine: Option<&Machine>, reading: &Reading, cx: &App) -> SharedString {
    let of = |thing: &str, label: &str| format!("{thing} {}", in_sentence(label)).into();
    let card_name = |address: &str| {
        let name = machine.and_then(|machine| machine.card_name(address, cx));
        name.unwrap_or_else(|| format!("GPU {address}"))
    };
    match reading {
        Reading::Cpu | Reading::CpuTemperature => "CPU".into(),
        Reading::Core { id } => format!("Core {id}").into(),
        Reading::Memory { metric } => match metric {
            MemoryMetric::Ram | MemoryMetric::Swap | MemoryMetric::Waiting => metric.label().into(),
            MemoryMetric::Apps | MemoryMetric::Cache | MemoryMetric::Kernel => {
                of("Memory", metric.label())
            }
        },
        Reading::Gpu { card, metric } => of(&card_name(card), metric.label()),
        Reading::GpuTemperature { card } => card_name(card).into(),
        Reading::CpuPower => of("CPU", POWER),
        Reading::MemoryPower => of("Memory", POWER),
        Reading::GpuPower { card } => of(&card_name(card), POWER),
        Reading::Disk { disk, metric } => {
            let snapshot = machine.and_then(|machine| machine.disks(cx));
            let names = snapshot.iter().flat_map(|it| &it.disks);
            of(only(names.map(|it| &it.info.name), disk), metric.label())
        }
        Reading::DiskTemperature { disk } => {
            let snapshot = machine.and_then(|machine| machine.ssds(cx));
            let names = snapshot.iter().flat_map(|it| &it.ssds);
            only(names.map(|it| &it.info.name), disk).to_owned().into()
        }
        Reading::Source { .. } => {
            let snapshot = machine.and_then(|machine| machine.external(cx));
            let sources = snapshot.as_ref().map_or(&[][..], |it| &it.sources);
            let named = named(reading, sources);
            let name = named.map(|named| format!("{} · {}", named.source, named.full()));
            name.unwrap_or_default().into()
        }
    }
}

/// A machine that is not configured is called by its ID.
pub fn machine_name(id: &str, servers: &ServersConfig) -> String {
    if id == LOCAL_SERVER_ID {
        return LOCAL_SERVER_NAME.to_owned();
    }
    let server = servers.find_remote(id);
    server.map_or_else(|| id.to_owned(), |server| server.name.clone())
}

/// A source that is not there is called by its ID.
fn named<'a>(reading: &'a Reading, sources: &'a [SourceReading]) -> Option<Named<'a>> {
    let Reading::Source {
        source,
        metric,
        labels,
        ..
    } = reading
    else {
        return None;
    };
    let found = sources.iter().find(|it| it.id == *source);
    Some(Named {
        source: found.map_or(source, |it| &it.name),
        metric,
        labels,
    })
}

/// "Disk" if it is the only one.
fn only<'a>(mut names: impl Iterator<Item = &'a String>, name: &'a str) -> &'a str {
    match (names.next(), names.next()) {
        (Some(first), None) if first == name => "Disk",
        _ => name,
    }
}

/// "Video decode" becomes "video decode", but "VRAM" and "3D" stay.
fn in_sentence(label: &str) -> String {
    let mut chars = label.chars();
    match (chars.next(), chars.next()) {
        (Some(first), Some(second)) if second.is_lowercase() => {
            let rest = &label[first.len_utf8()..];
            first.to_lowercase().chain(rest.chars()).collect()
        }
        _ => label.to_owned(),
    }
}

/// What a block is about, such as "CPU · Memory", and of which machine if there are several.
pub fn title(block: &Block, servers: &ServersConfig) -> SharedString {
    let topics = topics(block);
    if servers.remote.is_empty() || block.lines().is_empty() {
        return topics;
    }
    let mut machines: Vec<&str> = Vec::new();
    for line in block.lines() {
        if !machines.contains(&line.machine.as_str()) {
            machines.push(&line.machine);
        }
    }
    match machines[..] {
        [machine] => format!("{topics} on {}", machine_name(machine, servers)),
        [first, second] => {
            let [first, second] = [first, second].map(|id| machine_name(id, servers));
            format!("{topics} on {first} and {second}")
        }
        _ => format!("{topics} on {} machines", machines.len()),
    }
    .into()
}

fn topics(block: &Block) -> SharedString {
    if block.lines().is_empty() {
        return "Empty".into();
    }
    let mut topics: Vec<String> = Vec::new();
    for line in block.lines() {
        let page = match &line.reading {
            Reading::Cpu | Reading::Core { .. } => Page::Cpu.label(),
            Reading::Memory { .. } => Page::Memory.label(),
            Reading::Gpu { .. } => Page::Gpu.label(),
            Reading::Disk { .. } => Page::Disks.label(),
            Reading::CpuTemperature
            | Reading::GpuTemperature { .. }
            | Reading::DiskTemperature { .. } => TEMPERATURE,
            Reading::CpuPower | Reading::MemoryPower | Reading::GpuPower { .. } => POWER,
            Reading::Source { .. } => "",
        };
        let topic = match named(&line.reading, &[]) {
            Some(named) => named.title(),
            None => page.to_owned(),
        };
        if !topics.contains(&topic) {
            topics.push(topic);
        }
    }
    topics.join(" · ").into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::board::Board;

    #[test]
    fn labels_fit_in_a_sentence() {
        assert_eq!(in_sentence("Video decode"), "video decode");
        assert_eq!(in_sentence("VRAM"), "VRAM");
        assert_eq!(in_sentence("3D"), "3D");
        assert_eq!(in_sentence(""), "");
    }

    #[test]
    fn only_one_of_several_disks_is_named() {
        let names = ["a".to_owned(), "b".to_owned()];
        assert_eq!(only(names[..1].iter(), "a"), "Disk");
        assert_eq!(only(names.iter(), "a"), "a");
        assert_eq!(only(names[..1].iter(), "gone"), "gone");
    }

    #[test]
    fn a_title_lists_every_kind() {
        let mut board = Board::default();
        let metric = MemoryMetric::Ram;
        for reading in [
            Reading::Cpu,
            Reading::Core { id: 1 },
            Reading::CpuTemperature,
            Reading::CpuPower,
            Reading::Memory { metric },
        ] {
            board.toggle(0, LOCAL_SERVER_ID, reading);
        }
        let title = title(board.block(0).unwrap(), &ServersConfig::default());
        assert_eq!(title, "CPU · Temperature · Power · Memory");
    }

    #[test]
    fn a_title_says_which_machines_only_if_there_are_several() {
        let mut servers = ServersConfig::default();
        let mut board = Board::default();
        let mut title_with = |machine: &str, servers: &ServersConfig| {
            board.toggle(0, machine, Reading::Cpu);
            title(board.block(0).unwrap(), servers)
        };
        assert_eq!(title_with(LOCAL_SERVER_ID, &servers), "CPU");
        let one = servers.add("Prod".into(), "one@test".into());
        let two = servers.add(String::new(), "two@test".into());
        assert_eq!(title_with(&one, &servers), "CPU on My PC and Prod");
        assert_eq!(title_with(&two, &servers), "CPU on 3 machines");
        title_with(LOCAL_SERVER_ID, &servers);
        assert_eq!(title_with(&two, &servers), "CPU on Prod");
        assert_eq!(title(&Board::default().blocks()[0], &servers), "Empty");
    }
}
