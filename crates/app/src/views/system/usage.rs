use std::{collections::HashSet, sync::Arc};

use gpui::{
    App, Context, IntoElement, Pixels, Render, SharedString, Size, Subscription, Window, div,
    prelude::*, px,
};
use monitor_core::{CpuSnapshot, DiskSnapshot, GpuSnapshot, MemorySnapshot, VolumeSpace};
use monitor_design::{Connected, SEAM, ShapeGauge, Theme, TypeScaleExt, type_scale};

use super::{Section, body};
use crate::{
    config::AppConfig,
    format,
    hub::{Hub, TopicSubscription},
    layout::Page,
    views::page::adaptive,
};

/// How busy or how full each main part is. A click on one opens its page.
pub struct Usage {
    cpu: TopicSubscription<CpuSnapshot>,
    memory: TopicSubscription<MemorySnapshot>,
    gpus: TopicSubscription<GpuSnapshot>,
    disks: TopicSubscription<DiskSnapshot>,
    _config: Subscription,
}

struct Reading {
    page: Page,
    label: &'static str,
    percent: Option<f32>,
    detail: SharedString,
}

const COUNT: usize = 4;
const TILE_HEIGHT: Pixels = px(188.);

fn columns(width: Pixels) -> usize {
    if width >= px(560.) { COUNT } else { COUNT / 2 }
}

impl Section for Usage {
    const NAME: &'static str = "Usage";
    const HAS_TITLE: bool = false;

    fn new(cx: &mut Context<Self>) -> Self {
        let hub = cx.global::<Hub>().clone();
        Self {
            cpu: hub.subscribe(cx),
            memory: hub.subscribe(cx),
            gpus: hub.subscribe(cx),
            disks: hub.subscribe(cx),
            // Which graphics card is shown.
            _config: cx.observe_global::<AppConfig>(|_, cx| cx.notify()),
        }
    }

    fn height(&self, width: Pixels, _: &App) -> Pixels {
        let rows = COUNT / columns(width);
        TILE_HEIGHT * rows as f32 + SEAM * (rows - 1) as f32
    }
}

impl Usage {
    fn readings(&self, cx: &App) -> [Reading; COUNT] {
        [
            cpu(self.cpu.latest(cx).as_deref()),
            memory(self.memory.latest(cx).as_deref()),
            gpu(
                self.gpus.latest(cx).as_ref(),
                cx.global::<AppConfig>().gpu.selected,
            ),
            storage(self.disks.latest(cx).as_deref()),
        ]
    }

    fn content(&mut self, size: Size<Pixels>, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let columns = columns(size.width);
        let scheme = Theme::of(cx);
        let tiles = self.readings(cx).into_iter().enumerate();
        let tiles = tiles.map(|(index, reading)| {
            let Reading {
                page,
                label,
                percent,
                detail,
            } = reading;
            div()
                .id(label)
                .debug_selector(|| format!("usage-{label}"))
                .h(TILE_HEIGHT)
                .min_w_0()
                .px_3()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .bg(scheme.surface_container_high)
                .connected(index, COUNT, columns)
                .cursor_pointer()
                .hover(|tile| tile.bg(scheme.surface_container_highest))
                .on_click(move |_, _, cx| {
                    AppConfig::update(cx, |app| app.layout.show_alone(page));
                })
                .child(ShapeGauge::new(
                    ("gauge", index),
                    page.shape(),
                    percent,
                    format::percent(percent, 0),
                ))
                .child(
                    div()
                        .mt_3()
                        .type_emphasized(type_scale::TITLE_SMALL)
                        .text_color(scheme.on_surface)
                        .child(label),
                )
                .child(
                    div()
                        .max_w_full()
                        .h(px(16.))
                        .truncate()
                        .type_style(type_scale::BODY_SMALL)
                        .text_color(scheme.on_surface_variant)
                        .child(detail),
                )
        });
        body::<Self>().child(
            div()
                .grid()
                .grid_cols(columns as u16)
                .gap(SEAM)
                .children(tiles),
        )
    }
}

impl Render for Usage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        crate::views::testing::count_render("Usage");
        adaptive(cx, Self::content)
    }
}

fn cpu(cpu: Option<&CpuSnapshot>) -> Reading {
    Reading {
        page: Page::Cpu,
        label: "CPU",
        percent: cpu.and_then(|cpu| Some(cpu.usage.as_ref()?.total)),
        detail: cpu.map_or_else(SharedString::default, |cpu| {
            format::cpu_sensors(&cpu.sensors)
        }),
    }
}

fn memory(memory: Option<&MemorySnapshot>) -> Reading {
    // Without a total, nothing is known yet.
    let known = memory.filter(|memory| memory.total > 0);
    Reading {
        page: Page::Memory,
        label: "Memory",
        percent: known.and_then(MemorySnapshot::used_percent),
        detail: known.map_or_else(SharedString::default, |memory| {
            format::part_of(memory.used(), memory.total)
        }),
    }
}

/// The card that its page shows.
fn gpu(gpus: Option<&Arc<GpuSnapshot>>, selected: usize) -> Reading {
    let gpu = gpus.and_then(|gpus| gpus.gpus.get(selected).or_else(|| gpus.gpus.first()));
    Reading {
        page: Page::Gpu,
        label: "GPU",
        percent: gpu.and_then(|gpu| gpu.readings.usage),
        detail: match gpu {
            Some(gpu) if gpu.asleep => "Asleep".into(),
            Some(gpu) => format::gpu_sensors(&gpu.readings),
            None => SharedString::default(),
        },
    }
}

/// Of the disks that belong to the machine: a full USB stick says nothing about it.
fn storage(disks: Option<&DiskSnapshot>) -> Reading {
    let space = disks.and_then(internal_space);
    Reading {
        page: Page::Disks,
        label: "Storage",
        percent: space.map(|space| format::fraction(space.used, space.total) * 100.),
        detail: space.map_or_else(SharedString::default, |space| {
            format::part_of(space.used, space.total)
        }),
    }
}

/// `None` if the space of no volume is known.
fn internal_space(disks: &DiskSnapshot) -> Option<VolumeSpace> {
    // One that spans several disks is in each of them.
    let mut counted = HashSet::new();
    let disks = disks.disks.iter().filter(|disk| !disk.info.removable);
    disks
        .flat_map(|disk| &disk.volumes)
        .filter(|volume| counted.insert(&volume.mount_point))
        .filter_map(|volume| volume.space)
        .reduce(|sum, space| VolumeSpace {
            used: sum.used + space.used,
            available: sum.available + space.available,
            total: sum.total + space.total,
        })
}

#[cfg(test)]
mod tests {
    use monitor_core::{Disk, DiskInfo, Volume};

    use super::*;

    #[test]
    fn what_was_not_measured_has_no_percentage() {
        let readings = [cpu(None), memory(None), gpu(None, 0), storage(None)];
        assert!(readings.iter().all(|it| it.percent.is_none()));
        assert_eq!(memory(Some(&MemorySnapshot::default())).percent, None);
        assert_eq!(storage(Some(&DiskSnapshot::default())).percent, None);
    }

    #[test]
    fn counts_each_volume_of_the_machine_once() {
        let volume = |mount_point: &str, used| Volume {
            mount_point: mount_point.into(),
            filesystem: "ext4".into(),
            space: Some(VolumeSpace {
                used,
                available: 100 - used,
                total: 100,
            }),
        };
        let disk = |removable, volumes| Disk {
            info: DiskInfo {
                removable,
                ..Default::default()
            }
            .into(),
            volumes,
            ..Default::default()
        };
        let snapshot = DiskSnapshot {
            disks: vec![
                disk(false, vec![volume("/", 10), volume("/raid", 50)]),
                disk(false, vec![volume("/raid", 50)]),
                disk(true, vec![volume("/usb", 100)]),
            ],
            ..Default::default()
        };
        let percent = storage(Some(&snapshot)).percent.unwrap();
        assert!((percent - 30.).abs() < 0.01, "{percent}");
    }
}
