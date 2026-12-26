use gpui::{
    App, Context, Div, ElementId, FocusHandle, IntoElement, KeyDownEvent, Pixels, Point, Render,
    SharedString, Window, div, prelude::*, px,
};
use monitor_core::Metric;
use monitor_design::{
    Chip, Popover, Theme, TypeScaleExt, context_menu, font_family, series_color, type_scale,
};

use super::sources::Sources;
use crate::{
    board::{Block, Reading},
    config::AppConfig,
    time_machine::TimeMachine,
    views::chart::Plotted,
};

/// Offers everything a block can show, where the block was clicked. It stays open, so that several
/// things can be combined.
///
/// The charts of the other pages offer their lines in a `ClickMenu`. Here there are too many, of too
/// many devices, for one list.
pub struct ReadingPicker {
    open: Option<Open>,
    /// Different for each time that it opens, so that each time it appears anew.
    openings: usize,
    /// The button that is going down now closes it.
    is_closing: bool,
    focus: FocusHandle,
}

struct Open {
    block: u32,
    /// Where it was clicked in the window.
    position: Point<Pixels>,
    sources: Sources,
}

/// Readings with something in common.
struct Section {
    title: SharedString,
    explanation: Option<&'static str>,
    readings: Vec<(Reading, SharedString)>,
}

impl Section {
    fn new(
        title: impl Into<SharedString>,
        readings: impl IntoIterator<Item = (Reading, SharedString)>,
    ) -> Self {
        Self {
            title: title.into(),
            explanation: None,
            readings: readings.into_iter().collect(),
        }
    }

    fn explained(mut self, explanation: &'static str) -> Self {
        self.explanation = Some(explanation);
        self
    }
}

impl ReadingPicker {
    const WIDTH: Pixels = px(380.);
    const MAX_CHIP_WIDTH: Pixels = px(300.);

    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            open: None,
            openings: 0,
            is_closing: false,
            focus: cx.focus_handle(),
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
        self.openings += 1;
        self.open = Some(Open {
            block,
            position,
            sources: Sources::all(cx),
        });
        // For the Escape key.
        self.focus.focus(window, cx);
        cx.notify();
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        self.open = None;
        cx.notify();
    }
}

/// What was measured at the moment shown, and what `block` shows even if it was not.
fn sections(block: &Block, sources: &Sources, cx: &App) -> Vec<Section> {
    let mut sections = Vec::new();
    let mut temperatures = Vec::new();
    if let Some(cpu) = sources.cpu(cx) {
        sections.push(Section::new("CPU", [(Reading::Cpu, "Usage".into())]));
        if cpu.temperatures.is_known() {
            temperatures.push((Reading::CpuTemperature, "CPU".into()));
        }
    }
    if let Some(memory) = sources.memory(cx) {
        let metrics = known(|metric| memory.history.get(metric).is_some());
        let readings = metrics.map(|metric| (Reading::Memory { metric }, metric.label().into()));
        sections.push(Section::new("Memory", readings));
    }
    if let Some(gpus) = sources.gpus(cx) {
        for gpu in &gpus.gpus {
            let card = &gpu.info.address;
            let name = SharedString::from(gpu.info.name.clone());
            let metrics = known(|metric| gpu.history.get(metric).is_some());
            let readings = metrics.map(|metric| {
                let card = card.clone();
                (Reading::Gpu { card, metric }, metric.label().into())
            });
            sections.push(Section::new(name.clone(), readings));
            if gpu.temperatures.is_known() {
                temperatures.push((Reading::GpuTemperature { card: card.clone() }, name));
            }
        }
    }
    let disks = sources.disks(cx);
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
        sections.push(Section::new(model(name), readings));
    }
    sections.push(
        Section::new("Temperature", temperatures)
            .explained("In °C, so it takes the place of percentages"),
    );
    if let Some(ssds) = sources.ssds(cx) {
        let measured = ssds.ssds.iter().filter(|ssd| ssd.temperatures.is_known());
        let readings = measured.map(|ssd| {
            let disk = ssd.info.name.clone();
            let label = model(&disk);
            (Reading::DiskTemperature { disk }, label)
        });
        sections.push(
            Section::new("Temperature of disks", readings)
                .explained("Over minutes, so it is in a chart without the others"),
        );
    }

    // Last, since there may be dozens.
    if let Some(cpu) = sources.cpu(cx) {
        let cores = cpu.core_history.iter().map(|core| {
            let label = core.id.to_string().into();
            (Reading::Core { id: core.id }, label)
        });
        sections.push(Section::new("CPU cores", cores));
    }

    let is_offered = |reading: &Reading| {
        let mut offered = sections.iter().flat_map(|section| &section.readings);
        offered.any(|(offered, _)| offered == reading)
    };
    let missing: Vec<_> = block
        .lines()
        .iter()
        .filter(|line| !is_offered(&line.reading))
        .map(|line| (line.reading.clone(), sources.name(&line.reading, cx)))
        .collect();
    sections.push(Section::new("Not measured here", missing));
    sections.retain(|section| !section.readings.is_empty());
    sections
}

fn known<M: Metric>(is_known: impl Fn(M) -> bool) -> impl Iterator<Item = M> {
    M::ALL
        .iter()
        .copied()
        .filter(move |metric| is_known(*metric))
}

/// Shows or hides a reading in `block`.
fn chip(block: &Block, reading: Reading, label: SharedString, name: &str, cx: &App) -> Div {
    let line = block.lines().iter().find(|line| line.reading == reading);
    let is_full = block.is_full_for(&reading);
    let id = block.id();
    let chip = Chip::new(
        ElementId::from(SharedString::from(format!("{reading:?}"))),
        label,
    )
    .filter(line.is_some())
    .max_w(ReadingPicker::MAX_CHIP_WIDTH)
    .inert(is_full);
    let chip = match line {
        // The color of its line.
        Some(line) => {
            chip.show_check(false)
                .leading(div().flex_none().size_2().rounded_full().bg(
                    if block.lines().len() == 1 {
                        Theme::of(cx).primary
                    } else {
                        series_color(line.color, cx)
                    },
                ))
        }
        None => chip,
    };
    div()
        .debug_selector(|| format!("reading-{name}"))
        .when(is_full, |chip| chip.opacity(0.5))
        .child(chip.on_click(move |_, _, cx| {
            let reading = reading.clone();
            AppConfig::update(cx, |app| app.board.toggle(id, reading));
        }))
}

impl Render for ReadingPicker {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let board = &cx.global::<AppConfig>().board;
        let shown = self.open.as_ref().and_then(|open| {
            // Gone once the block is.
            Some((open, board.block(open.block)?))
        });
        let scheme = Theme::of(cx);
        let quiet = |text: SharedString| {
            div()
                .type_style(type_scale::BODY_SMALL)
                .text_color(scheme.on_surface_variant)
                .child(text)
        };
        let popover = shown.map(|(open, block)| {
            let sections = sections(block, &open.sources, cx);
            let hint = if block.lines().len() >= Block::MAX_LINES {
                format!("{} lines are the most a chart can show", Block::MAX_LINES)
            } else if !sections.is_empty() {
                "Combine as many as you want".into()
            } else if TimeMachine::global(cx).read(cx).moment().is_some() {
                "Nothing was recorded at this moment".into()
            } else {
                "Waiting for the first measurements".into()
            };
            let content = Popover::new(("reading-picker", self.openings), Self::WIDTH)
                .child(
                    div()
                        .child(
                            div()
                                .type_style(type_scale::TITLE_MEDIUM)
                                .text_color(scheme.on_surface)
                                .child("What this block shows"),
                        )
                        .child(quiet(hint.into())),
                )
                .children(sections.into_iter().map(|section| {
                    let chips = section.readings.into_iter().map(|(reading, label)| {
                        let name = open.sources.name(&reading, cx);
                        let name = match reading {
                            Reading::CpuTemperature
                            | Reading::GpuTemperature { .. }
                            | Reading::DiskTemperature { .. } => format!("{name} temperature"),
                            _ => name.to_string(),
                        };
                        chip(block, reading, label, &name, cx)
                    });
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
                                        .text_color(scheme.on_surface)
                                        .child(section.title),
                                )
                                .children(section.explanation.map(|text| quiet(text.into()))),
                        )
                        .child(div().flex().flex_wrap().gap_2().children(chips))
                }));
            context_menu(
                open.position,
                div()
                    .debug_selector(|| "reading-picker".into())
                    .font_family(font_family())
                    .track_focus(&self.focus)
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
