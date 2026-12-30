use gpui::{
    App, Context, IntoElement, Pixels, Render, SharedString, Size, Window, div, prelude::*, px,
};
use monitor_core::{
    Battery, BatteryState, CpuInfo, CpuSnapshot, Display, Gpu, GpuSnapshot, MemoryInfo,
    MemorySnapshot, SystemInfo, SystemSnapshot,
};
use monitor_design::{BATTERY_ICON, BOARD_ICON, Emblem, EmblemState, Icon, ShapeName, Theme};

use super::{DESCRIBED_HEIGHT, Section, Tiles, body, described, nothing};
use crate::{
    config::{AppConfig, CpuTab, GpuTab, MemoryTab, SystemTab},
    format,
    hub::{Hub, TopicSubscription},
    layout::Page,
    views::page::adaptive,
};

/// What is in the computer and plugged into it, except for what the other sections show.
pub struct Hardware {
    system: TopicSubscription<SystemSnapshot>,
    cpu: TopicSubscription<CpuSnapshot>,
    memory: TopicSubscription<MemorySnapshot>,
    gpus: TopicSubscription<GpuSnapshot>,
}

/// Where clicking a hardware card pushes the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Target {
    CpuHardware,
    MemoryHardware,
    GpuHardware(usize),
    Motherboard,
}

impl Target {
    fn open(self, cx: &mut App) {
        AppConfig::update(cx, |app| match self {
            Self::CpuHardware => {
                app.cpu.tab = CpuTab::Hardware;
                app.layout.show_alone(Page::Cpu);
            }
            Self::MemoryHardware => {
                app.memory.tab = MemoryTab::Hardware;
                app.layout.show_alone(Page::Memory);
            }
            Self::GpuHardware(index) => {
                app.gpu.selected = index;
                app.gpu.tab = GpuTab::Hardware;
                app.layout.show_alone(Page::Gpu);
            }
            Self::Motherboard => {
                app.system.tab = SystemTab::Motherboard;
                if !app.layout.shows(Page::System) {
                    app.layout.show_alone(Page::System);
                }
            }
        });
    }
}

/// One piece of hardware.
#[derive(Debug, PartialEq)]
struct Part {
    icon: &'static str,
    shape: ShapeName,
    state: EmblemState,
    label: &'static str,
    name: SharedString,
    detail: SharedString,
    target: Option<Target>,
    selector: Option<SharedString>,
}

impl Section for Hardware {
    const NAME: &'static str = "Hardware";

    fn new(cx: &mut Context<Self>) -> Self {
        let hub = cx.global::<Hub>().clone();
        Self {
            system: hub.subscribe(cx),
            cpu: hub.subscribe(cx),
            memory: hub.subscribe(cx),
            gpus: hub.subscribe(cx),
        }
    }

    fn height(&self, width: Pixels, cx: &App) -> Pixels {
        tiles(self.parts(cx).len(), width).total_height()
    }
}

fn tiles(count: usize, width: Pixels) -> Tiles {
    Tiles::new(count, width, DESCRIBED_HEIGHT + px(24.))
}

impl Hardware {
    fn parts(&self, cx: &App) -> Vec<Part> {
        let mut parts = Vec::new();
        parts.extend(self.cpu.latest(cx).map(|cpu| processor(&cpu.info)));
        parts.extend(self.memory.latest(cx).map(|it| memory(&it)));
        if let Some(gpus) = self.gpus.latest(cx) {
            parts.extend(
                gpus.gpus
                    .iter()
                    .enumerate()
                    .map(|(index, gpu)| graphics(index, gpu)),
            );
        }
        if let Some(system) = self.system.latest(cx) {
            parts.extend(board(&system.info));
            parts.extend(firmware(&system.info));
            parts.extend(system.displays.iter().map(display));
            parts.extend(system.batteries.iter().map(battery));
        }
        parts
    }

    fn content(&mut self, size: Size<Pixels>, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let parts = self.parts(cx);
        if parts.is_empty() {
            return body::<Self>().child(nothing("No data", cx));
        }
        let tiles = tiles(parts.len(), size.width);
        let hover_bg = Theme::of(cx).surface_container_highest;
        let chevron_color = Theme::of(cx).on_surface_variant;
        let parts = parts.into_iter().enumerate().map(|(index, part)| {
            let emblem = Emblem::new(("part", index), part.icon, part.shape).measured(part.state);
            let row = described(emblem, part.label, part.name, part.detail, cx)
                .px_4()
                .when(part.target.is_some(), |row| {
                    row.child(
                        div().flex_none().child(
                            Icon::new("chevron-right")
                                .size(px(18.))
                                .color(chevron_color),
                        ),
                    )
                });
            let selector = part.selector;
            match part.target {
                Some(target) => div().child(
                    div()
                        .id(("part-tile", index))
                        .when_some(selector, |tile, sel| {
                            tile.debug_selector(move || sel.to_string())
                        })
                        .size_full()
                        .flex()
                        .items_center()
                        .cursor_pointer()
                        .hover(move |tile| tile.bg(hover_bg))
                        .on_click(move |_, _, cx| target.open(cx))
                        .child(row.flex_1().min_w_0()),
                ),
                None => row,
            }
        });
        body::<Self>().child(tiles.grid(parts, cx))
    }
}

impl Render for Hardware {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        crate::views::testing::count_render("Hardware");
        adaptive(cx, Self::content)
    }
}

/// One that looks like its page, where there is more about it.
fn of_page(
    page: Page,
    label: &'static str,
    name: SharedString,
    detail: SharedString,
    target: Target,
    selector: SharedString,
) -> Part {
    Part {
        icon: page.icon(),
        shape: page.shape(),
        state: EmblemState::Calm,
        label,
        name,
        detail,
        target: Some(target),
        selector: Some(selector),
    }
}

fn processor(info: &CpuInfo) -> Part {
    let cores = format!("{} cores, {} threads", info.cores, info.threads);
    let name = info.model.clone().unwrap_or_else(|| "Unknown model".into());
    of_page(
        Page::Cpu,
        "Processor",
        name.into(),
        cores.into(),
        Target::CpuHardware,
        "hardware-Processor".into(),
    )
}

fn memory(memory: &MemorySnapshot) -> Part {
    let info = &memory.info;
    let kind = format::common(info, |module| module.kind.clone());
    // What is installed or, if the machine does not say, what the system can use.
    let size = match info.installed() {
        Some(bytes) => format::module_size(bytes),
        None if memory.total > 0 => format::bytes(memory.total).to_string(),
        None => "Unknown size".into(),
    };
    let name = [Some(size), kind].into_iter().flatten().collect::<Vec<_>>();
    of_page(
        Page::Memory,
        "Memory",
        name.join(" ").into(),
        modules(info),
        Target::MemoryHardware,
        "hardware-Memory".into(),
    )
}

fn modules(info: &MemoryInfo) -> SharedString {
    let used = info.modules.len();
    format::join([
        format::common(info, |module| module.brand.clone()),
        format::common(info, |module| module.speed).map(|speed| format!("{speed} MT/s")),
        info.slots
            .filter(|_| used > 0)
            .map(|slots| format!("{used} of {slots} slots")),
    ])
}

fn graphics(index: usize, gpu: &Gpu) -> Part {
    let vram = gpu.readings.vram.map(|vram| {
        let size = format::bytes(vram.total);
        match gpu.readings.vram_kind {
            Some(kind) => format!("{size} {}", kind.label()),
            None => size.to_string(),
        }
    });
    let kind = gpu.info.integrated.map(|integrated| {
        let kind = if integrated {
            "Integrated"
        } else {
            "Dedicated"
        };
        kind.to_owned()
    });
    let pcie = gpu
        .pcie
        .map(|link| format!("PCIe {}", format::pcie(link.max)));
    of_page(
        Page::Gpu,
        "Graphics",
        gpu.info.name.clone().into(),
        format::join([kind, vram, pcie]),
        Target::GpuHardware(index),
        format!("hardware-Graphics-{index}").into(),
    )
}

/// `None` if it is unknown, as in a virtual machine, which has none.
fn board(info: &SystemInfo) -> Option<Part> {
    Some(Part {
        icon: BOARD_ICON,
        shape: ShapeName::Square,
        state: EmblemState::Calm,
        label: "Motherboard",
        name: info.board.clone()?.into(),
        detail: info.architecture.clone().unwrap_or_default().into(),
        target: Some(Target::Motherboard),
        selector: Some("hardware-Motherboard".into()),
    })
}

fn firmware(info: &SystemInfo) -> Option<Part> {
    let firmware = &info.firmware;
    let name = [firmware.vendor.clone(), firmware.version.clone()];
    let name = name.into_iter().flatten().collect::<Vec<_>>().join(" ");
    let secure_boot = firmware.secure_boot.map(|on| {
        let state = if on { "on" } else { "off" };
        format!("Secure Boot {state}")
    });
    (!name.is_empty()).then(|| Part {
        icon: "shield",
        shape: ShapeName::Clover8,
        state: EmblemState::Calm,
        label: if firmware.uefi { "UEFI" } else { "Firmware" },
        name: name.into(),
        detail: format::join([firmware.date.clone(), secure_boot]),
        target: Some(Target::Motherboard),
        selector: Some("hardware-Firmware".into()),
    })
}

fn display(display: &Display) -> Part {
    let resolution = display.resolution;
    Part {
        icon: "monitor",
        shape: ShapeName::Pebble,
        state: EmblemState::Calm,
        label: "Display",
        name: match &display.name {
            Some(name) => name.clone().into(),
            // Those built into laptops often have no name.
            None => display.connector.clone().into(),
        },
        detail: format::join([
            resolution.map(|(width, height)| format!("{width} × {height}")),
            display
                .diagonal_inches
                .map(|inches| format!("{inches:.0} inches")),
            display.name.is_some().then(|| display.connector.clone()),
        ]),
        target: None,
        selector: None,
    }
}

fn battery(battery: &Battery) -> Part {
    /// From here down, it is time to look for a socket.
    const LOW: f32 = 20.;
    let is_draining = battery.state == Some(BatteryState::Discharging);
    let state = match battery.charge {
        None => EmblemState::Unknown,
        Some(charge) if charge <= LOW && is_draining => EmblemState::Critical,
        Some(_) => EmblemState::Calm,
    };
    let name = format::join([
        battery.charge.map(|charge| format!("{charge:.0}%")),
        battery.state.map(|state| state.label().to_owned()),
    ]);
    Part {
        icon: BATTERY_ICON,
        shape: ShapeName::Pill,
        state,
        label: "Battery",
        name: if name.is_empty() {
            battery.name.clone().into()
        } else {
            name
        },
        detail: format::join([
            battery.health.map(|health| format!("{health:.0}% health")),
            battery.cycles.map(|cycles| format!("{cycles} cycles")),
            // A full one that is plugged in has none.
            battery
                .power_watts
                .filter(|watts| *watts > 0.)
                .map(|watts| format::watts(Some(watts)).into()),
        ]),
        target: None,
        selector: None,
    }
}

#[cfg(test)]
mod tests {
    use monitor_core::FirmwareInfo;

    use super::*;

    #[test]
    fn what_is_unknown_is_left_out() {
        assert_eq!(board(&SystemInfo::default()), None);
        assert_eq!(firmware(&SystemInfo::default()), None);
        assert_eq!(processor(&CpuInfo::default()).name, "Unknown model");
        assert_eq!(memory(&MemorySnapshot::default()).name, "Unknown size");
        let unknown = battery(&Battery {
            name: "BAT0".into(),
            ..Default::default()
        });
        assert_eq!((unknown.name, unknown.detail), ("BAT0".into(), "".into()));
        assert_eq!(unknown.state, EmblemState::Unknown);
        let unnamed = display(&Display {
            connector: "eDP-1".into(),
            ..Default::default()
        });
        assert_eq!((unnamed.name, unnamed.detail), ("eDP-1".into(), "".into()));
    }

    #[test]
    fn describes_what_is_known() {
        let screen = display(&Display {
            connector: "HDMI-A-1".into(),
            name: Some("Screen".into()),
            resolution: Some((1920, 1080)),
            diagonal_inches: Some(27.15),
        });
        assert_eq!(screen.detail, "1920 × 1080 · 27 inches · HDMI-A-1");
        let info = SystemInfo {
            firmware: FirmwareInfo {
                vendor: Some("Maker".into()),
                version: Some("1.G0".into()),
                date: Some("2023-10-16".into()),
                uefi: true,
                secure_boot: Some(false),
                ..Default::default()
            },
            ..Default::default()
        };
        let firmware = firmware(&info).unwrap();
        assert_eq!((firmware.label, &*firmware.name), ("UEFI", "Maker 1.G0"));
        assert_eq!(firmware.detail, "2023-10-16 · Secure Boot off");
    }

    #[test]
    fn a_low_battery_stands_out_only_while_it_drains() {
        let state = |charge, state| {
            battery(&Battery {
                charge: Some(charge),
                state: Some(state),
                ..Default::default()
            })
            .state
        };
        assert_eq!(state(10., BatteryState::Discharging), EmblemState::Critical);
        assert_eq!(state(10., BatteryState::Charging), EmblemState::Calm);
        assert_eq!(state(80., BatteryState::Discharging), EmblemState::Calm);
    }
}
