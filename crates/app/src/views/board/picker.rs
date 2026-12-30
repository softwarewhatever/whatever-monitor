use std::collections::BTreeSet;

use gpui::{
    AnyElement, App, Context, Div, ElementId, Empty, Entity, Focusable, Hsla, IntoElement,
    KeyDownEvent, Pixels, Point, Render, SharedString, Subscription, Window, div, prelude::*, px,
};
use monitor_core::{Metric, MetricKind};
use monitor_design::{
    ChartClass, Chip, Icon, IconButton, LAPTOP_ICON, Popover, TextField, TextFieldEvent, Theme,
    TypeScaleExt, context_menu, corner, font_family, series_color, style_choice, type_scale,
};

use super::sources::{Machine, Sources, machine_name, name, title};
use crate::{
    backend::ConnectionState,
    board::{Block, Line, Reading, Scale},
    config::AppConfig,
    servers::{Reach, ServerManager},
    time_machine::TimeMachine,
    views::{chart::Plotted, power::POWER, source_chart::Named},
};

/// Offers everything a block can show, of every machine, where the block was clicked. It stays open,
/// so that several things can be combined.
///
/// The charts of the other pages offer their lines in a `ClickMenu`. Here there are too many, of too
/// many devices, for one list. So it can be searched and filtered, and only one machine is unfolded
/// until then.
pub struct ReadingPicker {
    open: Option<Open>,
    /// Different for each time that it opens, so that each time it appears anew.
    openings: usize,
    /// The button that is going down now closes it.
    is_closing: bool,
    search: Entity<TextField>,
    _search: Subscription,
    _config: Subscription,
    _servers: Subscription,
}

struct Open {
    block: u32,
    /// Where it was clicked in the window.
    position: Point<Pixels>,
    sources: Sources,
    filter: Filter,
    /// The machine that is unfolded at first: the one the block is about.
    home: String,
    /// The machines that the user unfolded or folded since the filter changed.
    toggled: BTreeSet<String>,
    /// The long sections shown whole: their machines and titles.
    whole: BTreeSet<(String, SharedString)>,
    _reach: Reach,
}

/// What the user is looking for. Not in the config: the next time, most would seem to be missing.
#[derive(Default)]
struct Filter {
    query: SharedString,
    kind: Option<Kind>,
}

impl Filter {
    fn is_empty(&self) -> bool {
        self.query.trim().is_empty() && self.kind.is_none()
    }
}

/// What can share a chart, more or less.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Usage,
    Temperature,
    Power,
    Status,
    Metric,
}

impl Kind {
    const ALL: [Self; 5] = [
        Self::Usage,
        Self::Temperature,
        Self::Power,
        Self::Status,
        Self::Metric,
    ];

    fn of(reading: &Reading) -> Self {
        match reading.scale() {
            Scale::Percent => Self::Usage,
            Scale::Celsius => Self::Temperature,
            Scale::Watts => Self::Power,
            Scale::Status => Self::Status,
            Scale::Amount { .. } => Self::Metric,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Usage => "Usage",
            Self::Temperature => "Temperature",
            Self::Power => POWER,
            Self::Status => "Up or down",
            Self::Metric => "Source metrics",
        }
    }
}

/// Something that a block can show.
struct Offer {
    line: Line,
    /// What it is called in its section.
    label: SharedString,
}

/// Readings of one machine with something in common.
struct Section {
    title: SharedString,
    explanation: Option<&'static str>,
    offers: Vec<Offer>,
}

/// All the sections of a machine.
struct Group {
    id: String,
    name: String,
    /// Why there may be nothing of it.
    problem: Option<&'static str>,
    sections: Vec<Section>,
}

impl Group {
    fn count(&self) -> usize {
        self.sections.iter().map(|it| it.offers.len()).sum()
    }
}

impl ReadingPicker {
    const WIDTH: Pixels = px(440.);
    const MAX_CHIP_WIDTH: Pixels = px(300.);
    /// Two lines of chips, and a bit of the third.
    const MAX_SHOWN_HEIGHT: Pixels = px(88.);
    /// A section with more than these is only shown in part.
    const MAX_OFFERS: usize = 12;

    pub fn new(cx: &mut Context<Self>) -> Self {
        let picker = cx.weak_entity();
        let search = cx.new(|cx| {
            TextField::new(cx)
                .compact()
                .icon("search")
                .placeholder("Search machine, source or metric")
                .trailing(move |_, cx| {
                    let has_query = |it: &Self| {
                        let open = it.open.as_ref();
                        open.is_some_and(|open| !open.filter.query.is_empty())
                    };
                    let picker = picker.clone();
                    if !picker.upgrade().is_some_and(|it| has_query(it.read(cx))) {
                        return Empty.into_any_element();
                    }
                    IconButton::new("clear-search", "x")
                        .size(px(24.))
                        .tooltip("Clear")
                        .on_click(move |_, _, cx| {
                            // Fails only if the page is already gone.
                            let _ = picker.update(cx, |this, cx| {
                                this.search.update(cx, |field, cx| field.set_text("", cx));
                            });
                        })
                        .into_any_element()
                })
        });
        let servers = ServerManager::global(cx);
        Self {
            open: None,
            openings: 0,
            is_closing: false,
            _search: cx.subscribe(&search, |this, _, event: &TextFieldEvent, cx| match event {
                TextFieldEvent::Changed(text) => {
                    let text = text.clone();
                    this.change_filter(|filter| filter.query = text, cx);
                }
                TextFieldEvent::Submitted(_) => this.toggle_first(cx),
                TextFieldEvent::Cancelled => this.close(cx),
            }),
            search,
            _config: cx.observe_global::<AppConfig>(|this, cx| this.follow(cx)),
            _servers: cx.observe(&servers, |this, _, cx| this.follow(cx)),
        }
    }

    /// Must run on every press on the page, before anything else. A click that only closes the picker
    /// must not open it again.
    pub fn note_press(&mut self) {
        self.is_closing = self.open.is_some();
    }

    pub fn show(
        &mut self,
        block: u32,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if std::mem::take(&mut self.is_closing) {
            return;
        }
        let app = cx.global::<AppConfig>();
        let first = app.board.block(block).and_then(|it| it.lines().first());
        let home = first.map_or(&app.servers.selected, |line| &line.machine);
        let home = home.clone();
        self.openings += 1;
        self.search.update(cx, |field, cx| field.set_text("", cx));
        let reach = ServerManager::reach_all(cx);
        self.open = Some(Open {
            block,
            position,
            sources: Sources::default(),
            filter: Filter::default(),
            home,
            toggled: BTreeSet::new(),
            whole: BTreeSet::new(),
            _reach: reach,
        });
        self.follow(cx);
        // Whoever knows what they want can type it right away.
        self.search
            .update(cx, |field, cx| field.focus_handle(cx).focus(window, cx));
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        if self.open.take().is_some() {
            // Not now, as the servers may be what is closing it.
            cx.defer(ServerManager::release);
            cx.notify();
        }
    }

    /// Subscribes to the machines that are there now.
    fn follow(&mut self, cx: &mut Context<Self>) {
        let Some(open) = &mut self.open else {
            return;
        };
        if cx.global::<AppConfig>().board.block(open.block).is_none() {
            return self.close(cx);
        }
        open.sources.follow_all(cx);
        cx.notify();
    }

    fn change_filter(&mut self, change: impl FnOnce(&mut Filter), cx: &mut Context<Self>) {
        if let Some(open) = &mut self.open {
            change(&mut open.filter);
            open.toggled.clear();
            cx.notify();
        }
    }

    /// What the Enter key does after a search.
    fn toggle_first(&mut self, cx: &mut Context<Self>) {
        let Some(open) = self.open.as_ref().filter(|it| !it.filter.is_empty()) else {
            return;
        };
        let groups = groups(&open.sources, &open.filter, cx);
        let sections = groups.into_iter().flat_map(|group| group.sections);
        if let Some(offer) = sections.flat_map(|section| section.offers).next() {
            toggle(open.block, offer.line, cx);
        }
    }
}

fn toggle(block: u32, line: Line, cx: &mut App) {
    AppConfig::update(cx, |app| {
        app.board.toggle(block, &line.machine, line.reading);
    });
}

/// What each machine has that `filter` lets through.
fn groups(sources: &Sources, filter: &Filter, cx: &App) -> Vec<Group> {
    let servers = &cx.global::<AppConfig>().servers;
    let manager = ServerManager::global(cx).read(cx);
    let query = filter.query.to_lowercase();
    let words: Vec<_> = query.split_whitespace().collect();
    let group = |id: String| {
        let machine = sources.machine(&id);
        let name = machine_name(&id, servers);
        let mut sections = machine.map_or_else(Vec::new, |it| sections(&id, it, cx));
        for section in &mut sections {
            let title = &section.title;
            section.offers.retain(|offer| {
                filter
                    .kind
                    .is_none_or(|kind| kind == Kind::of(&offer.line.reading))
                    && (words.is_empty()
                        || contains_all(&words, &search_text(offer, title, &name, machine, cx)))
            });
        }
        sections.retain(|section| !section.offers.is_empty());
        let problem = match manager.connection_state(&id, cx) {
            Some(ConnectionState::Connected) => None,
            Some(ConnectionState::Connecting | ConnectionState::Installing(_)) => {
                Some("Connecting…")
            }
            Some(ConnectionState::NeedsInstall { .. }) => Some("Its agent is not installed"),
            Some(ConnectionState::Reconnecting(_) | ConnectionState::Disconnected(_)) | None => {
                Some("No connection")
            }
        };
        Group {
            id,
            name,
            problem,
            sections,
        }
    };
    let ids = servers.all().into_iter().map(|entry| entry.id);
    ids.map(group).collect()
}

fn contains_all(words: &[&str], text: &str) -> bool {
    words.iter().all(|word| text.contains(word))
}

/// Everything that `offer` can be found by, in lowercase.
fn search_text(
    offer: &Offer,
    title: &str,
    machine_name: &str,
    machine: Option<&Machine>,
    cx: &App,
) -> String {
    let reading = &offer.line.reading;
    // Whoever knows a metric knows it by its real name.
    let metric = match reading {
        Reading::Source { metric, .. } => metric,
        _ => "",
    };
    let name = name(machine, reading, cx);
    let (label, kind) = (&offer.label, Kind::of(reading).label());
    format!("{machine_name} {title} {label} {name} {kind} {metric}").to_lowercase()
}

/// What was measured on a machine at the moment shown.
fn sections(id: &str, machine: &Machine, cx: &App) -> Vec<Section> {
    let section = |title: SharedString, readings: Vec<(Reading, SharedString)>| Section {
        title,
        explanation: None,
        offers: readings
            .into_iter()
            .map(|(reading, label)| Offer {
                line: Line {
                    machine: id.to_owned(),
                    reading,
                    color: 0,
                },
                label,
            })
            .collect(),
    };
    let explained = |explanation, section| Section {
        explanation: Some(explanation),
        ..section
    };
    let mut sections = Vec::new();
    let mut temperatures = Vec::new();
    let mut powers = Vec::new();
    if let Some(cpu) = machine.cpu(cx) {
        sections.push(section("CPU".into(), vec![(Reading::Cpu, "Usage".into())]));
        if cpu.temperatures.is_known() {
            temperatures.push((Reading::CpuTemperature, "CPU".into()));
        }
        if cpu.power.is_known() {
            powers.push((Reading::CpuPower, "CPU".into()));
        }
    }
    if let Some(memory) = machine.memory(cx) {
        let metrics = known(|metric| memory.history.get(metric).is_some());
        let readings = metrics.map(|metric| (Reading::Memory { metric }, metric.label().into()));
        sections.push(section("Memory".into(), readings.collect()));
        if memory.power.is_known() {
            powers.push((Reading::MemoryPower, "Memory".into()));
        }
    }
    if let Some(gpus) = machine.gpus(cx) {
        for gpu in &gpus.gpus {
            let card = &gpu.info.address;
            let name = SharedString::from(gpu.info.name.clone());
            let metrics = known(|metric| gpu.history.get(metric).is_some());
            let readings = metrics.map(|metric| {
                let card = card.clone();
                (Reading::Gpu { card, metric }, metric.label().into())
            });
            sections.push(section(name.clone(), readings.collect()));
            if gpu.temperatures.is_known() {
                temperatures.push((Reading::GpuTemperature { card: card.clone() }, name.clone()));
            }
            // It would be that of the CPU again.
            let has_cpu = powers.iter().any(|(it, _)| *it == Reading::CpuPower);
            let is_listed = gpu.shares_power() && has_cpu;
            if gpu.power.is_known() && !is_listed {
                powers.push((Reading::GpuPower { card: card.clone() }, name));
            }
        }
    }
    let disks = machine.disks(cx);
    let disks = disks.as_ref().map_or(&[][..], |snapshot| &snapshot.disks);
    let model = |name: &str| {
        let disk = disks.iter().find(|disk| disk.info.name == name);
        let model = disk.and_then(|disk| disk.info.model.clone());
        SharedString::from(model.unwrap_or_else(|| name.to_owned()))
    };
    for disk in disks {
        let name = &disk.info.name;
        let metrics = known(|metric| disk.history.get(metric).is_some());
        let readings = metrics.map(|metric| {
            let disk = name.clone();
            (Reading::Disk { disk, metric }, metric.label().into())
        });
        sections.push(section(model(name), readings.collect()));
    }
    if let Some(ssds) = machine.ssds(cx) {
        let measured = ssds.ssds.iter().filter(|ssd| ssd.temperatures.is_known());
        let readings = measured.map(|ssd| {
            let disk = ssd.info.name.clone();
            let label = model(&disk);
            (Reading::DiskTemperature { disk }, label)
        });
        temperatures.extend(readings);
    }
    sections.push(section("Temperature".into(), temperatures));
    sections.push(section(POWER.into(), powers));

    let external = machine.external(cx);
    for source in external.iter().flat_map(|it| &it.sources) {
        let readings = source.metrics.iter().map(|metric| {
            let reading = Reading::Source {
                source: source.id.clone(),
                metric: metric.name.clone(),
                labels: metric.labels.clone(),
                rate: metric.kind == MetricKind::Counter,
            };
            let named = Named {
                source: &source.name,
                metric: &metric.name,
                labels: &metric.labels,
            };
            (reading, named.full().into())
        });
        let (statuses, amounts) =
            readings.partition(|(reading, _): &(_, _)| reading.scale() == Scale::Status);
        sections.push(explained(
            "Up or down, so it has a chart of its own",
            section(format!("{} · Status", source.name).into(), statuses),
        ));
        sections.push(section(source.name.clone().into(), amounts));
    }

    // Last, since there may be dozens.
    if let Some(cpu) = machine.cpu(cx) {
        let cores = cpu.core_history.iter().map(|core| {
            let label = core.id.to_string().into();
            (Reading::Core { id: core.id }, label)
        });
        sections.push(section("CPU cores".into(), cores.collect()));
    }
    sections.retain(|section| !section.offers.is_empty());
    sections
}

fn known<M: Metric>(is_known: impl Fn(M) -> bool) -> impl Iterator<Item = M> {
    M::ALL
        .iter()
        .copied()
        .filter(move |metric| is_known(*metric))
}

/// What a line looks like in its block.
fn line_color(block: &Block, line: &Line, cx: &App) -> Hsla {
    if block.lines().len() == 1 || block.is_status() {
        Theme::of(cx).primary
    } else {
        series_color(line.color, cx)
    }
}

/// Shows or hides a reading in `block`.
fn chip(block: &Block, offer: Offer, sources: &Sources, cx: &App) -> Div {
    let Offer { line, label } = offer;
    let shown = block.line(&line.machine, &line.reading);
    let is_full = block.is_full_for(&line.machine, &line.reading);
    let id = block.id();
    let chip = Chip::new(
        ElementId::from(SharedString::from(format!("{:?}", line.reading))),
        label,
    )
    .filter(shown.is_some())
    .max_w(ReadingPicker::MAX_CHIP_WIDTH)
    .inert(is_full);
    let chip = match shown {
        Some(line) => chip
            .show_check(false)
            .leading(dot(line_color(block, line, cx))),
        None => chip,
    };
    div()
        .debug_selector(|| selector("reading", &line, sources, cx))
        .when(is_full, |chip| chip.opacity(0.5))
        .child(chip.on_click(move |_, _, cx| toggle(id, line.clone(), cx)))
}

/// For tests: the readings of this computer without its name.
fn selector(prefix: &str, line: &Line, sources: &Sources, cx: &App) -> String {
    let name = full_name(line, sources, cx);
    if line.machine == crate::config::LOCAL_SERVER_ID {
        format!("{prefix}-{name}")
    } else {
        format!("{prefix}-{}-{name}", line.machine)
    }
}

/// What a line is called without its section around it.
fn full_name(line: &Line, sources: &Sources, cx: &App) -> String {
    let name = sources.name(line, cx);
    match line.reading.scale() {
        Scale::Celsius => format!("{name} temperature"),
        _ => name.to_string(),
    }
}

fn dot(color: Hsla) -> Div {
    div().flex_none().size_2().rounded_full().bg(color)
}

fn quiet(text: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .type_style(type_scale::BODY_SMALL)
        .text_color(Theme::of(cx).on_surface_variant)
        .child(text.into())
}

impl Open {
    fn is_unfolded(&self, machine: &str) -> bool {
        // What was looked for must be seen.
        let by_default = !self.filter.is_empty() || self.home == machine;
        by_default != self.toggled.contains(machine)
    }

    /// What `block` shows already, whatever is being looked for.
    fn shown(&self, block: &Block, cx: &App) -> Option<Div> {
        if block.lines().is_empty() {
            return None;
        }
        let servers = &cx.global::<AppConfig>().servers;
        let id = block.id();
        // What they have in common is in the title, and would push the rest out of the chips.
        let names = self.sources.names(block, cx);
        let chips = block.lines().iter().zip(names).map(|(line, label)| {
            let line = line.clone();
            let chip_id = format!("shown {} {:?}", line.machine, line.reading);
            div()
                .debug_selector(|| selector("shown", &line, &self.sources, cx))
                .child(
                    Chip::new(ElementId::from(SharedString::from(chip_id)), label)
                        .filter(true)
                        .show_check(false)
                        .leading(dot(line_color(block, &line, cx)))
                        .max_w(ReadingPicker::MAX_CHIP_WIDTH)
                        .on_click(move |_, _, cx| toggle(id, line.clone(), cx)),
                )
        });
        Some(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(quiet(
                    format!("{}. A click removes it.", title(block, servers)),
                    cx,
                ))
                .child(
                    div()
                        .id("shown")
                        .max_h(ReadingPicker::MAX_SHOWN_HEIGHT)
                        .overflow_y_scroll()
                        .flex()
                        .flex_wrap()
                        .gap_2()
                        .children(chips),
                ),
        )
    }
}

impl ReadingPicker {
    /// The search, and the kinds to choose from.
    fn header(&self, open: &Open, block: &Block, cx: &Context<Self>) -> Div {
        let hint = if block.is_full() {
            format!("{} are the most this chart can show", block.max_lines())
        } else {
            "Combine as many as you want".into()
        };
        let id = block.id();
        let class = match block.is_status() {
            true => ChartClass::Status,
            false => ChartClass::Values,
        };
        let style = style_choice(class, block.style(), cx, move |style, cx| {
            AppConfig::update(cx, |app| app.board.set_style(id, style));
        });
        let kinds = Kind::ALL.map(|kind| {
            let is_on = open.filter.kind == Some(kind);
            let label = kind.label();
            div().debug_selector(|| format!("kind-{label}")).child(
                Chip::new(label, label).filter(is_on).on_click(cx.listener(
                    move |this, _, _, cx| {
                        let kind = (!is_on).then_some(kind);
                        this.change_filter(|filter| filter.kind = kind, cx);
                    },
                )),
            )
        });
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .child(
                        div()
                            .type_style(type_scale::TITLE_MEDIUM)
                            .text_color(Theme::of(cx).on_surface)
                            .child("What this block shows"),
                    )
                    .child(quiet(hint, cx))
                    // Always here, so that nothing moves with the first thing chosen.
                    .child(style.pt_1()),
            )
            .child(self.search.clone())
            .child(div().flex().flex_wrap().gap_2().children(kinds))
    }

    /// A machine's name, which folds and unfolds what it has.
    fn machine_row(&self, open: &Open, group: &Group, cx: &Context<Self>) -> impl IntoElement {
        let scheme = Theme::of(cx);
        let id = group.id.clone();
        let is_unfolded = open.is_unfolded(&id);
        let note = match (group.problem, group.count()) {
            (Some(problem), 0) => problem.into(),
            (_, 0) => "Nothing measured yet".into(),
            (_, count) => count.to_string(),
        };
        let is_local = id == crate::config::LOCAL_SERVER_ID;
        div()
            .id(ElementId::from(SharedString::from(format!("machine {id}"))))
            .debug_selector(|| format!("machine-{id}"))
            .h(px(40.))
            .px_3()
            .rounded(corner::M)
            .bg(scheme.surface_container_highest)
            .text_color(scheme.on_surface)
            .cursor_pointer()
            .flex()
            .items_center()
            .gap_2()
            .child(
                Icon::new(if is_unfolded {
                    "chevron-down"
                } else {
                    "chevron-right"
                })
                .size(px(16.))
                .color(scheme.on_surface_variant),
            )
            .child(
                Icon::new(if is_local { LAPTOP_ICON } else { "terminal" })
                    .size(px(16.))
                    .color(scheme.primary),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .type_style(type_scale::LABEL_LARGE)
                    .child(group.name.clone()),
            )
            .child(quiet(note, cx).flex_none())
            .on_click(cx.listener(move |this, _, _, cx| {
                if let Some(open) = &mut this.open {
                    if !open.toggled.remove(&id) {
                        open.toggled.insert(id.clone());
                    }
                    cx.notify();
                }
            }))
    }

    fn section(
        &self,
        open: &Open,
        block: &Block,
        machine: &str,
        section: Section,
        cx: &Context<Self>,
    ) -> Div {
        let key = (machine.to_owned(), section.title.clone());
        let mut offers = section.offers;
        let is_whole = offers.len() <= Self::MAX_OFFERS || open.whole.contains(&key);
        let left_out = if is_whole {
            0
        } else {
            offers.len() - Self::MAX_OFFERS
        };
        offers.truncate(offers.len() - left_out);
        let more = (left_out > 0).then(|| {
            let selector = format!("more-{}", section.title);
            div().debug_selector(|| selector).child(
                Chip::new("more", format!("+{left_out} more"))
                    .muted(true)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(open) = &mut this.open {
                            open.whole.insert(key.clone());
                            cx.notify();
                        }
                    })),
            )
        });
        let chips = offers
            .into_iter()
            .map(|offer| chip(block, offer, &open.sources, cx));
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .child(
                        div()
                            .truncate()
                            .type_style(type_scale::LABEL_LARGE)
                            .text_color(Theme::of(cx).on_surface)
                            .child(section.title.clone()),
                    )
                    .children(section.explanation.map(|text| quiet(text, cx))),
            )
            .child(
                div()
                    // The same reading may be in another section with the same ID.
                    .id(ElementId::from(SharedString::from(format!(
                        "{machine} {}",
                        section.title
                    ))))
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .children(chips)
                    .children(more),
            )
    }

    /// What there is to choose from, by machine if there are several.
    fn offers(&self, open: &Open, block: &Block, cx: &Context<Self>) -> Vec<AnyElement> {
        let mut groups = groups(&open.sources, &open.filter, cx);
        let is_filtered = !open.filter.is_empty();
        let has_several = groups.len() > 1;
        if is_filtered {
            groups.retain(|group| !group.sections.is_empty());
        }
        if groups.iter().all(|group| group.sections.is_empty()) && !has_several || groups.is_empty()
        {
            let text = if is_filtered {
                "Nothing like that is measured"
            } else if TimeMachine::global(cx).read(cx).moment().is_some() {
                "Nothing was recorded at this moment"
            } else {
                "Waiting for the first measurements"
            };
            let empty = quiet(text, cx).debug_selector(|| "nothing-found".into());
            return vec![empty.into_any_element()];
        }
        let mut elements = Vec::new();
        for group in groups {
            if has_several {
                elements.push(self.machine_row(open, &group, cx).into_any_element());
                if !open.is_unfolded(&group.id) {
                    continue;
                }
            }
            let sections = group.sections.into_iter();
            elements.extend(sections.map(|section| {
                self.section(open, block, &group.id, section, cx)
                    .into_any_element()
            }));
        }
        elements
    }
}

impl Render for ReadingPicker {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let board = &cx.global::<AppConfig>().board;
        let shown = self.open.as_ref().and_then(|open| {
            // Gone once the block is.
            Some((open, board.block(open.block)?))
        });
        let popover = shown.map(|(open, block)| {
            let content = Popover::new(("reading-picker", self.openings), Self::WIDTH)
                .header(self.header(open, block, cx))
                .children(self.offers(open, block, cx));
            let content = match open.shown(block, cx) {
                Some(shown) => content.footer(shown),
                None => content,
            };
            context_menu(
                open.position,
                div()
                    .debug_selector(|| "reading-picker".into())
                    .font_family(font_family())
                    .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                        if event.keystroke.key == "escape" {
                            this.close(cx);
                        }
                    }))
                    .occlude()
                    .on_mouse_down_out(cx.listener(|this, _, _, cx| this.close(cx)))
                    .child(content),
            )
        });
        // Without an area of its own, it does not get in the way of the board.
        div().absolute().size_0().children(popover)
    }
}
