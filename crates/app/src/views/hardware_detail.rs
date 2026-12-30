//! Full hardware detail views shared by CPU, GPU, Memory, and Motherboard tabs.

use gpui::{App, Div, ObjectFit, Pixels, SharedString, div, img, prelude::*, px};
use monitor_core::{
    CpuSnapshot, Gpu, GpuSnapshot, MemoryModule, MemorySlot, MemorySnapshot, MemoryTimings,
    SystemSnapshot,
};
use monitor_design::{
    BRAND_AMD_LOGO, BRAND_APPLE_LOGO, BRAND_ARM_LOGO, BRAND_ASROCK_LOGO, BRAND_ASUS_LOGO,
    BRAND_DELL_LOGO, BRAND_FRAMEWORK_LOGO, BRAND_GIGABYTE_LOGO, BRAND_HP_LOGO, BRAND_INTEL_LOGO,
    BRAND_LENOVO_LOGO, BRAND_MSI_LOGO, BRAND_NVIDIA_LOGO, BRAND_QUALCOMM_LOGO,
    BRAND_SUPERMICRO_LOGO, CPU_IMAGE, Connected, Emblem, GPU_IMAGE, Icon, MOTHERBOARD_IMAGE,
    RAM_DIMM_IMAGE, RAM_EMPTY_IMAGE, RAM_SODIMM_IMAGE, SEAM, Segment, SegmentedButtons, ShapeName,
    TabularNumbers, Theme, TypeScaleExt, corner, last_span, type_scale,
};

use super::{gpu::power_label, page::detail_tiles};
use crate::{
    config::{AppConfig, CpuTab, GpuTab, MemoryTab},
    format,
    layout::Page,
};

const MIN_TILE_WIDTH: Pixels = px(156.);
const MIN_HERO_ART_WIDTH: Pixels = px(480.);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrandLogo {
    Amd,
    Intel,
    Nvidia,
    Arm,
    Apple,
    Qualcomm,
    Msi,
    Asus,
    Gigabyte,
    Asrock,
    Dell,
    Lenovo,
    Hp,
    Framework,
    Supermicro,
}

impl BrandLogo {
    pub fn asset(self) -> &'static str {
        match self {
            Self::Amd => BRAND_AMD_LOGO,
            Self::Intel => BRAND_INTEL_LOGO,
            Self::Nvidia => BRAND_NVIDIA_LOGO,
            Self::Arm => BRAND_ARM_LOGO,
            Self::Apple => BRAND_APPLE_LOGO,
            Self::Qualcomm => BRAND_QUALCOMM_LOGO,
            Self::Msi => BRAND_MSI_LOGO,
            Self::Asus => BRAND_ASUS_LOGO,
            Self::Gigabyte => BRAND_GIGABYTE_LOGO,
            Self::Asrock => BRAND_ASROCK_LOGO,
            Self::Dell => BRAND_DELL_LOGO,
            Self::Lenovo => BRAND_LENOVO_LOGO,
            Self::Hp => BRAND_HP_LOGO,
            Self::Framework => BRAND_FRAMEWORK_LOGO,
            Self::Supermicro => BRAND_SUPERMICRO_LOGO,
        }
    }
}

pub fn detect_brand(vendor: Option<&str>, model: Option<&str>) -> Option<BrandLogo> {
    for candidate in [vendor, model].into_iter().flatten() {
        let lower = candidate.to_lowercase();
        if let Some(brand) = match_brand(&lower) {
            return Some(brand);
        }
    }
    None
}

fn match_brand(text: &str) -> Option<BrandLogo> {
    const RULES: [(&[&str], BrandLogo); 15] = [
        (&["nvidia", "geforce"], BrandLogo::Nvidia),
        (
            &[
                "authenticamd",
                "advanced micro devices",
                "amd",
                "radeon",
                "ryzen",
            ],
            BrandLogo::Amd,
        ),
        (&["genuineintel", "intel"], BrandLogo::Intel),
        (&["apple"], BrandLogo::Apple),
        (&["qualcomm", "snapdragon"], BrandLogo::Qualcomm),
        (&["micro-star", "msi"], BrandLogo::Msi),
        (&["asustek", "asus", "rog"], BrandLogo::Asus),
        (&["gigabyte", "aorus"], BrandLogo::Gigabyte),
        (&["asrock"], BrandLogo::Asrock),
        (&["dell"], BrandLogo::Dell),
        (&["lenovo", "thinkpad"], BrandLogo::Lenovo),
        (&["hewlett-packard"], BrandLogo::Hp),
        (&["framework"], BrandLogo::Framework),
        (&["supermicro", "super micro"], BrandLogo::Supermicro),
        (&["arm"], BrandLogo::Arm),
    ];
    for (needles, logo) in RULES {
        if needles.iter().any(|needle| text.contains(needle)) {
            return Some(logo);
        }
    }
    // Avoid matching "hp" inside unrelated words like "chip".
    if text
        .split(|c: char| !c.is_alphanumeric())
        .any(|word| word == "hp")
    {
        return Some(BrandLogo::Hp);
    }
    None
}

/// Shared segmented tab strip matching `MemoryPage::tabs`.
pub fn tabs_bar(
    id: &'static str,
    selector: &'static str,
    labels: impl IntoIterator<Item = &'static str>,
    selected: usize,
    on_change: impl Fn(usize, &mut gpui::Window, &mut App) + 'static,
) -> Div {
    div().flex_none().flex().child(
        div().debug_selector(|| selector.into()).child(
            SegmentedButtons::new(id, labels.into_iter().map(Segment::label), selected)
                .on_change(on_change),
        ),
    )
}

fn empty_state(text: &'static str, cx: &App) -> Div {
    div()
        .py_6()
        .type_style(type_scale::BODY_MEDIUM)
        .text_color(Theme::of(cx).on_surface_variant)
        .child(text)
}

fn pill(text: SharedString, primary: bool, cx: &App) -> Div {
    let scheme = Theme::of(cx);
    let (bg, fg) = if primary {
        (scheme.primary_container, scheme.on_primary_container)
    } else {
        (scheme.surface_container_highest, scheme.on_surface_variant)
    };
    div()
        .flex_none()
        .px_2p5()
        .py_1()
        .rounded_full()
        .bg(bg)
        .text_color(fg)
        .type_style(type_scale::LABEL_MEDIUM)
        .child(text)
}

struct Hero<'a> {
    id: &'static str,
    label: &'static str,
    title: SharedString,
    subtitle: Option<SharedString>,
    brand: Option<BrandLogo>,
    fallback_icon: &'static str,
    fallback_shape: ShapeName,
    illustration: &'static str,
    badges: Vec<SharedString>,
    width: Pixels,
    _marker: std::marker::PhantomData<&'a ()>,
}

fn hardware_hero(hero: Hero<'_>, cx: &App) -> Div {
    let scheme = Theme::of(cx);
    let badge = match hero.brand {
        Some(brand) => img(brand.asset())
            .size(px(56.))
            .rounded(corner::M)
            .object_fit(ObjectFit::Contain)
            .into_any_element(),
        None => Emblem::new(hero.id, hero.fallback_icon, hero.fallback_shape)
            .size(px(56.))
            .into_any_element(),
    };
    div()
        .flex_none()
        .p_5()
        .rounded(corner::XL)
        .bg(scheme.surface_container_high)
        .flex()
        .items_center()
        .gap_4()
        .child(div().flex_none().child(badge))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .type_style(type_scale::LABEL_MEDIUM)
                        .text_color(scheme.primary)
                        .child(hero.label),
                )
                .child(
                    div()
                        .truncate()
                        .type_emphasized(type_scale::TITLE_LARGE)
                        .text_color(scheme.on_surface)
                        .child(hero.title),
                )
                .children(hero.subtitle.map(|subtitle| {
                    div()
                        .truncate()
                        .type_style(type_scale::BODY_MEDIUM)
                        .text_color(scheme.on_surface_variant)
                        .child(subtitle)
                }))
                .when(!hero.badges.is_empty(), |col| {
                    col.child(
                        div()
                            .pt_1()
                            .flex()
                            .flex_wrap()
                            .gap_1p5()
                            .children(hero.badges.into_iter().map(|b| pill(b, false, cx))),
                    )
                }),
        )
        .when(hero.width >= MIN_HERO_ART_WIDTH, |row| {
            row.child(
                div().flex_none().child(
                    img(hero.illustration)
                        .w(px(140.))
                        .h(px(84.))
                        .object_fit(ObjectFit::Contain),
                ),
            )
        })
}

fn spec_section(
    title: &'static str,
    items: Vec<(&'static str, SharedString)>,
    width: Pixels,
    min_column: Pixels,
    cx: &App,
) -> Option<Div> {
    if items.is_empty() {
        return None;
    }
    Some(
        div()
            .flex_none()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .type_emphasized(type_scale::TITLE_MEDIUM)
                    .text_color(Theme::of(cx).on_surface)
                    .child(title),
            )
            .child(detail_tiles(items, width, min_column, cx)),
    )
}

fn push_opt(
    items: &mut Vec<(&'static str, SharedString)>,
    label: &'static str,
    value: Option<impl Into<SharedString>>,
) {
    if let Some(value) = value {
        let value = value.into();
        if !value.is_empty() {
            items.push((label, value));
        }
    }
}

pub fn cpu_hardware(snapshot: Option<&CpuSnapshot>, width: Pixels, cx: &App) -> Div {
    let container = div()
        .debug_selector(|| "cpu-hardware".into())
        .flex_none()
        .w_full()
        .flex()
        .flex_col()
        .gap_4()
        .pb_4();
    let Some(cpu) = snapshot else {
        return container.child(empty_state("No data", cx));
    };
    let info = &cpu.info;
    let sensors = &cpu.sensors;
    let brand = detect_brand(info.vendor.as_deref(), info.model.as_deref())
        .or_else(|| detect_brand(info.vendor_id.as_deref(), None));
    let mut badges: Vec<SharedString> = Vec::new();
    if let Some(vendor) = &info.vendor {
        badges.push(vendor.clone().into());
    }
    if let Some(arch) = &info.architecture {
        badges.push(arch.clone().into());
    }
    if info.cores > 0 || info.threads > 0 {
        badges.push(format!("{} cores · {} threads", info.cores, info.threads).into());
    }
    if let Some(virt) = &info.virtualization {
        badges.push(virt.clone().into());
    }

    let mut processor = Vec::new();
    push_opt(&mut processor, "Brand", info.vendor.clone());
    push_opt(&mut processor, "Vendor ID", info.vendor_id.clone());
    push_opt(&mut processor, "Architecture", info.architecture.clone());
    if info.cores > 0 {
        processor.push(("Physical cores", info.cores.to_string().into()));
    }
    if info.threads > 0 {
        processor.push(("Logical threads", info.threads.to_string().into()));
    }
    push_opt(
        &mut processor,
        "Packages",
        info.packages.map(|p| p.to_string()),
    );
    let fms = match (info.family, info.model_id, info.stepping) {
        (Some(f), Some(m), Some(s)) => Some(format!("{f} / {m} / {s}")),
        (Some(f), Some(m), None) => Some(format!("{f} / {m}")),
        _ => None,
    };
    push_opt(&mut processor, "Family / Model / Stepping", fms);
    push_opt(&mut processor, "Microcode", info.microcode.clone());
    push_opt(
        &mut processor,
        "Virtualization",
        info.virtualization.clone(),
    );
    push_opt(
        &mut processor,
        "Address width",
        info.address_bits
            .map(|(phys, virt)| format!("{phys}-bit physical · {virt}-bit virtual")),
    );
    push_opt(
        &mut processor,
        "Scaling driver",
        info.scaling_driver.clone(),
    );

    let mut clocks = Vec::new();
    push_opt(
        &mut clocks,
        "Base clock",
        info.base_mhz.map(|mhz| format::gigahertz(mhz as f32)),
    );
    push_opt(
        &mut clocks,
        "Minimum clock",
        info.min_mhz.map(|mhz| format::gigahertz(mhz as f32)),
    );
    push_opt(
        &mut clocks,
        "Maximum clock",
        info.max_mhz.map(|mhz| format::gigahertz(mhz as f32)),
    );
    push_opt(
        &mut clocks,
        "Average clock",
        sensors.average_mhz().map(format::gigahertz),
    );
    push_opt(
        &mut clocks,
        "Boost limit",
        sensors.limit_mhz.map(format::gigahertz),
    );
    push_opt(
        &mut clocks,
        "Temperature",
        sensors.temperature_celsius.map(|c| format!("{c:.0} °C")),
    );
    push_opt(
        &mut clocks,
        "Power",
        sensors.power_watts.map(|watts| format::watts(Some(watts))),
    );

    let cache_items: Vec<(SharedString, SharedString)> = info
        .caches
        .iter()
        .map(|cache| {
            let label = format!("L{} {}", cache.level, cache.kind).into();
            let value = if cache.instances > 1 {
                format!(
                    "{} ({} × {})",
                    format::round_bytes(cache.size.saturating_mul(u64::from(cache.instances))),
                    cache.instances,
                    format::round_bytes(cache.size)
                )
            } else {
                format::round_bytes(cache.size).to_string()
            };
            (label, value.into())
        })
        .collect();

    container
        .child(hardware_hero(
            Hero {
                id: "cpu-hw-hero",
                label: "Processor",
                title: info
                    .model
                    .clone()
                    .unwrap_or_else(|| "Unknown processor".into())
                    .into(),
                subtitle: None,
                brand,
                fallback_icon: Page::Cpu.icon(),
                fallback_shape: Page::Cpu.shape(),
                illustration: CPU_IMAGE,
                badges,
                width,
                _marker: std::marker::PhantomData,
            },
            cx,
        ))
        .children(spec_section(
            "Processor",
            processor,
            width,
            MIN_TILE_WIDTH,
            cx,
        ))
        .children(spec_section(
            "Clocks, power & thermals",
            clocks,
            width,
            MIN_TILE_WIDTH,
            cx,
        ))
        .when(!cache_items.is_empty(), |col| {
            col.child(
                div()
                    .flex_none()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .type_emphasized(type_scale::TITLE_MEDIUM)
                            .text_color(Theme::of(cx).on_surface)
                            .child("Cache"),
                    )
                    .child(detail_tiles(cache_items, width, MIN_TILE_WIDTH, cx)),
            )
        })
        .when(!info.extensions.is_empty(), |col| {
            col.child(
                div()
                    .flex_none()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .type_emphasized(type_scale::TITLE_MEDIUM)
                            .text_color(Theme::of(cx).on_surface)
                            .child("Instruction sets"),
                    )
                    .child(
                        div()
                            .p_4()
                            .rounded(corner::L)
                            .bg(Theme::of(cx).surface_container_high)
                            .flex()
                            .flex_wrap()
                            .gap_2()
                            .children(
                                info.extensions
                                    .iter()
                                    .map(|ext| pill(ext.clone().into(), true, cx)),
                            ),
                    ),
            )
        })
}

pub fn gpu_hardware(gpu: Option<&Gpu>, width: Pixels, cx: &App) -> Div {
    let container = div()
        .debug_selector(|| "gpu-hardware".into())
        .flex_none()
        .w_full()
        .flex()
        .flex_col()
        .gap_4()
        .pb_4();
    let Some(gpu) = gpu else {
        return container.child(empty_state("No graphics card found", cx));
    };
    let info = &gpu.info;
    let readings = &gpu.readings;
    let brand = detect_brand(info.brand.as_deref(), Some(&info.name));
    let mut badges: Vec<SharedString> = Vec::new();
    if let Some(integrated) = info.integrated {
        badges.push(
            if integrated {
                "Integrated"
            } else {
                "Dedicated"
            }
            .into(),
        );
    }
    if info.boot_vga == Some(true) {
        badges.push("Boot VGA".into());
    }
    if let Some(driver) = &info.driver {
        badges.push(driver.clone().into());
    }
    if gpu.asleep {
        badges.push("Asleep".into());
    }

    let mut identity = Vec::new();
    push_opt(&mut identity, "Brand", info.brand.clone());
    push_opt(
        &mut identity,
        "Board partner",
        info.subsystem_vendor.clone(),
    );
    push_opt(&mut identity, "Driver", info.driver.clone());
    push_opt(&mut identity, "VBIOS", info.vbios.clone());
    push_opt(
        &mut identity,
        "Type",
        info.integrated
            .map(|i| if i { "Integrated GPU" } else { "Dedicated GPU" }),
    );
    push_opt(
        &mut identity,
        "Primary display",
        info.boot_vga.map(|b| if b { "Yes" } else { "No" }),
    );
    identity.push(("PCI address", info.address.clone().into()));
    push_opt(
        &mut identity,
        "PCI ID",
        info.vendor_id
            .zip(info.device_id)
            .map(|(v, d)| format!("{v:04x}:{d:04x}")),
    );
    push_opt(
        &mut identity,
        "Subsystem ID",
        info.subsystem_vendor_id
            .zip(info.subsystem_device_id)
            .map(|(v, d)| format!("{v:04x}:{d:04x}")),
    );
    push_opt(
        &mut identity,
        "Revision",
        info.revision.map(|r| format!("0x{r:02x}")),
    );

    let mut memory = Vec::new();
    push_opt(
        &mut memory,
        "Dedicated VRAM",
        readings.vram.map(|v| format::bytes(v.total)),
    );
    push_opt(
        &mut memory,
        "VRAM type",
        readings.vram_kind.map(|k| k.label()),
    );
    push_opt(
        &mut memory,
        "VRAM speed",
        readings
            .clocks
            .memory_mhz
            .map(|mhz| format::vram_speed(mhz, readings.vram_kind, info.integrated)),
    );
    push_opt(
        &mut memory,
        "Shared memory",
        readings.shared.map(|s| format::bytes(s.total)),
    );
    push_opt(
        &mut memory,
        "PCIe current",
        gpu.pcie.map(|links| format::pcie(links.current)),
    );
    push_opt(
        &mut memory,
        "PCIe max",
        gpu.pcie.map(|links| format::pcie(links.max)),
    );

    let mut clocks = Vec::new();
    push_opt(
        &mut clocks,
        "Core clock",
        readings.clocks.core_mhz.map(format::gigahertz),
    );
    push_opt(
        &mut clocks,
        "Core clock limit",
        readings.clocks.core_limit_mhz.map(format::gigahertz),
    );
    push_opt(
        &mut clocks,
        "Memory clock",
        readings
            .clocks
            .memory_mhz
            .map(|mhz| format!("{mhz:.0} MHz")),
    );
    push_opt(
        &mut clocks,
        "Temperature",
        readings.temperature_celsius.map(|c| format!("{c:.0} °C")),
    );
    push_opt(
        &mut clocks,
        power_label(gpu),
        readings.power_watts.map(|watts| format::watts(Some(watts))),
    );

    container
        .child(hardware_hero(
            Hero {
                id: "gpu-hw-hero",
                label: "Graphics",
                title: info.name.clone().into(),
                subtitle: info.brand.clone().map(Into::into),
                brand,
                fallback_icon: Page::Gpu.icon(),
                fallback_shape: Page::Gpu.shape(),
                illustration: GPU_IMAGE,
                badges,
                width,
                _marker: std::marker::PhantomData,
            },
            cx,
        ))
        .children(spec_section(
            "Identity & firmware",
            identity,
            width,
            MIN_TILE_WIDTH,
            cx,
        ))
        .children(spec_section(
            "Memory & bus",
            memory,
            width,
            MIN_TILE_WIDTH,
            cx,
        ))
        .children(spec_section(
            "Clocks, power & thermals",
            clocks,
            width,
            MIN_TILE_WIDTH,
            cx,
        ))
}

pub fn memory_hardware(snapshot: Option<&MemorySnapshot>, width: Pixels, cx: &App) -> Div {
    let container = div()
        .debug_selector(|| "memory-hardware".into())
        .flex_none()
        .w_full()
        .flex()
        .flex_col()
        .gap_4()
        .pb_4();
    let Some(memory) = snapshot else {
        return container.child(empty_state("No data", cx));
    };
    let info = &memory.info;
    let mut overview = Vec::new();
    push_opt(
        &mut overview,
        "Installed RAM",
        info.installed().map(format::module_size),
    );
    if memory.total > 0 {
        overview.push(("Usable RAM", format::bytes(memory.total)));
    }
    push_opt(
        &mut overview,
        "Hardware reserved",
        memory.reserved().map(format::bytes),
    );
    push_opt(
        &mut overview,
        "Max capacity",
        info.max_capacity.map(format::module_size),
    );
    let slots = info.effective_slots();
    let populated = slots.iter().filter(|slot| slot.module.is_some()).count();
    if let Some(total) = info.slots {
        overview.push(("Slots used", format!("{populated} of {total}").into()));
    } else if !slots.is_empty() {
        overview.push(("Slots used", populated.to_string().into()));
    }
    push_opt(
        &mut overview,
        "Type",
        format::common(info, |module| module.kind.clone()),
    );
    push_opt(
        &mut overview,
        "Speed",
        format::common(info, |module| module.speed).map(|speed| format!("{speed} MT/s")),
    );

    let columns: u16 = if width >= px(600.) && slots.len() > 1 {
        2
    } else {
        1
    };

    container
        .children(spec_section(
            "Overview",
            overview,
            width,
            MIN_TILE_WIDTH,
            cx,
        ))
        .child(
            div()
                .flex_none()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .type_emphasized(type_scale::TITLE_MEDIUM)
                        .text_color(Theme::of(cx).on_surface)
                        .child("Memory slots"),
                )
                .child(if slots.is_empty() {
                    empty_state("No slot details reported by firmware", cx)
                } else {
                    div().grid().grid_cols(columns).gap_3().children(
                        slots
                            .iter()
                            .map(|slot| memory_slot_card(slot, width / f32::from(columns), cx)),
                    )
                }),
        )
}

fn memory_slot_card(slot: &MemorySlot, card_width: Pixels, cx: &App) -> Div {
    let scheme = Theme::of(cx);
    let title = match &slot.locator {
        Some(locator) => format!("Slot {} · {locator}", slot.index + 1),
        None => format!("Slot {}", slot.index + 1),
    };
    let form_factor = slot
        .module
        .as_ref()
        .and_then(|module| module.form_factor.as_deref())
        .or(slot.form_factor.as_deref());
    let ram_image = match (&slot.module, form_factor) {
        (None, _) => RAM_EMPTY_IMAGE,
        (Some(_), Some(ff)) if ff.to_lowercase().contains("sodimm") => RAM_SODIMM_IMAGE,
        (Some(_), _) => RAM_DIMM_IMAGE,
    };
    let status_pill = match &slot.module {
        Some(module) => {
            let size = format::module_size(module.size);
            let label = match &module.kind {
                Some(kind) => format!("{size} {kind}"),
                None => size,
            };
            pill(label.into(), true, cx)
        }
        None => pill("Empty".into(), false, cx),
    };

    let card = div()
        .debug_selector(|| format!("memory-slot-{}", slot.index))
        .min_w_0()
        .p_4()
        .rounded(corner::L)
        .bg(scheme.surface_container_high)
        .flex()
        .flex_col()
        .gap_3()
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .truncate()
                                .type_emphasized(type_scale::TITLE_SMALL)
                                .text_color(scheme.on_surface)
                                .child(title),
                        )
                        .children(slot.bank_locator.clone().map(|bank| {
                            div()
                                .truncate()
                                .type_style(type_scale::BODY_SMALL)
                                .text_color(scheme.on_surface_variant)
                                .child(bank)
                        })),
                )
                .child(status_pill),
        )
        .child(
            div()
                .w_full()
                .px_4()
                .py_3()
                .rounded(corner::M)
                .bg(scheme.surface_container)
                .flex()
                .items_center()
                .justify_center()
                .child(
                    img(ram_image)
                        .w_full()
                        .max_w(px(280.))
                        .h(px(68.))
                        .object_fit(ObjectFit::Contain),
                ),
        );

    match &slot.module {
        Some(module) => {
            let rows = module_rows(module);
            let detail_cols: u16 = if card_width >= px(320.) { 2 } else { 1 };
            card.child(
                div()
                    .grid()
                    .grid_cols(detail_cols)
                    .gap_x_4()
                    .gap_y_2()
                    .children(rows.into_iter().map(|(label, value)| {
                        div()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .truncate()
                                    .type_style(type_scale::BODY_SMALL)
                                    .text_color(scheme.on_surface_variant)
                                    .child(label),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .type_emphasized(type_scale::BODY_MEDIUM)
                                    .tabular_numbers()
                                    .text_color(scheme.on_surface)
                                    .child(value),
                            )
                    })),
            )
        }
        None => card.child(
            div()
                .type_style(type_scale::BODY_SMALL)
                .text_color(scheme.on_surface_variant)
                .child(match form_factor {
                    Some(ff) => format!("Empty {ff} slot"),
                    None => "Empty slot".into(),
                }),
        ),
    }
}

fn module_rows(module: &MemoryModule) -> Vec<(&'static str, SharedString)> {
    let mut rows = Vec::new();
    push_opt(&mut rows, "Brand", module.brand.clone());
    push_opt(&mut rows, "Part number", module.part.clone());
    rows.push(("Capacity", format::module_size(module.size).into()));
    let kind = match (&module.kind, &module.type_detail) {
        (Some(kind), Some(detail)) => Some(format!("{kind} · {detail}")),
        (Some(kind), None) => Some(kind.clone()),
        (None, Some(detail)) => Some(detail.clone()),
        (None, None) => None,
    };
    push_opt(&mut rows, "Type", kind);
    push_opt(
        &mut rows,
        "Configured speed",
        module.speed.map(|s| format!("{s} MT/s")),
    );
    if let Some(max) = module.max_speed
        && Some(max) != module.speed
    {
        rows.push(("Rated speed", format!("{max} MT/s").into()));
    }
    if let Some(MemoryTimings {
        cas,
        row_to_column,
        precharge,
        active,
    }) = module.timings
    {
        rows.push((
            "Rated timings",
            format!("{cas}-{row_to_column}-{precharge}-{active}").into(),
        ));
    }
    push_opt(&mut rows, "Form factor", module.form_factor.clone());
    push_opt(
        &mut rows,
        "Rank",
        module.rank.map(|r| match r {
            1 => "Single rank (1R)".to_owned(),
            2 => "Dual rank (2R)".to_owned(),
            4 => "Quad rank (4R)".to_owned(),
            other => format!("{other}R"),
        }),
    );
    let width = match (module.data_width, module.total_width) {
        (Some(data), Some(total)) if total > data => {
            Some(format!("{total}-bit ({data}-bit data · ECC)"))
        }
        (Some(data), _) => Some(format!("{data}-bit")),
        (None, Some(total)) => Some(format!("{total}-bit")),
        (None, None) => None,
    };
    push_opt(&mut rows, "Bus width", width);
    push_opt(
        &mut rows,
        "Voltage",
        module
            .voltage_mv
            .map(|mv| format!("{:.2} V", mv as f32 / 1000.)),
    );
    push_opt(&mut rows, "Serial number", module.serial.clone());
    rows
}

pub fn motherboard_hardware(
    system: Option<&SystemSnapshot>,
    cpu: Option<&CpuSnapshot>,
    memory: Option<&MemorySnapshot>,
    gpus: Option<&GpuSnapshot>,
    width: Pixels,
    cx: &App,
) -> Div {
    let container = div()
        .debug_selector(|| "motherboard-hardware".into())
        .flex_none()
        .w_full()
        .flex()
        .flex_col()
        .gap_4()
        .pb_4();
    let Some(system) = system else {
        return container.child(empty_state("No data", cx));
    };
    let info = &system.info;
    let board_vendor = info.board_vendor.as_deref().or(info.sys_vendor.as_deref());
    let board_title = info
        .board_model
        .clone()
        .or_else(|| info.board.clone())
        .or_else(|| info.model.clone())
        .unwrap_or_else(|| "Unknown motherboard".into());
    let brand = detect_brand(board_vendor, Some(&board_title))
        .or_else(|| detect_brand(info.sys_vendor.as_deref(), info.model.as_deref()));

    let mut badges: Vec<SharedString> = Vec::new();
    if let Some(vendor) = board_vendor {
        badges.push(vendor.to_owned().into());
    }
    if let Some(chassis) = info.chassis {
        badges.push(chassis.label().into());
    }
    if let Some(arch) = &info.architecture {
        badges.push(arch.clone().into());
    }
    badges.push(if info.firmware.uefi { "UEFI" } else { "BIOS" }.into());

    let mut board = Vec::new();
    push_opt(&mut board, "Manufacturer", info.board_vendor.clone());
    push_opt(
        &mut board,
        "Model",
        info.board_model.clone().or_else(|| info.board.clone()),
    );
    push_opt(&mut board, "Revision", info.board_version.clone());
    push_opt(&mut board, "Chipset", info.chipset.clone());
    push_opt(&mut board, "Architecture", info.architecture.clone());
    push_opt(
        &mut board,
        "PCI devices",
        info.pci_devices_count.map(|c| c.to_string()),
    );
    push_opt(
        &mut board,
        "Chassis",
        info.chassis.map(|chassis| chassis.label()),
    );
    push_opt(&mut board, "Chassis vendor", info.chassis_vendor.clone());
    push_opt(&mut board, "Chassis version", info.chassis_version.clone());

    let mut sys = Vec::new();
    push_opt(&mut sys, "Vendor", info.sys_vendor.clone());
    push_opt(&mut sys, "Product name", info.product_name.clone());
    push_opt(&mut sys, "Product version", info.product_version.clone());
    push_opt(&mut sys, "Product family", info.product_family.clone());
    push_opt(&mut sys, "Model", info.model.clone());

    let fw = &info.firmware;
    let mut firmware = Vec::new();
    push_opt(&mut firmware, "Vendor", fw.vendor.clone());
    push_opt(&mut firmware, "Version", fw.version.clone());
    push_opt(&mut firmware, "Release", fw.release.clone());
    push_opt(&mut firmware, "Date", fw.date.clone());
    firmware.push((
        "Boot mode",
        if fw.uefi { "UEFI" } else { "Legacy BIOS" }.into(),
    ));
    push_opt(
        &mut firmware,
        "Secure Boot",
        fw.secure_boot.map(|on| if on { "On" } else { "Off" }),
    );

    let mut links: Vec<(
        Page,
        &'static str,
        SharedString,
        SharedString,
        Option<usize>,
    )> = Vec::new();
    if let Some(cpu) = cpu {
        links.push((
            Page::Cpu,
            "Processor",
            cpu.info
                .model
                .clone()
                .unwrap_or_else(|| "Unknown model".into())
                .into(),
            format!("{} cores, {} threads", cpu.info.cores, cpu.info.threads).into(),
            None,
        ));
    }
    if let Some(memory) = memory {
        let size = memory
            .info
            .installed()
            .map(format::module_size)
            .unwrap_or_else(|| format::bytes(memory.total).to_string());
        let slots = memory
            .info
            .slots
            .map(|s| format!("{} of {s} slots", memory.info.modules.len()));
        let max = memory
            .info
            .max_capacity
            .map(|m| format!("max {}", format::module_size(m)));
        links.push((
            Page::Memory,
            "Memory",
            size.into(),
            format::join([slots, max]),
            None,
        ));
    }
    if let Some(gpus) = gpus {
        for (index, gpu) in gpus.gpus.iter().enumerate() {
            links.push((
                Page::Gpu,
                "Graphics",
                gpu.info.name.clone().into(),
                gpu.info.address.clone().into(),
                Some(index),
            ));
        }
    }

    container
        .child(hardware_hero(
            Hero {
                id: "mb-hw-hero",
                label: "Motherboard",
                title: board_title.into(),
                subtitle: board_vendor.map(|v| v.to_owned().into()),
                brand,
                fallback_icon: monitor_design::BOARD_ICON,
                fallback_shape: ShapeName::Square,
                illustration: MOTHERBOARD_IMAGE,
                badges,
                width,
                _marker: std::marker::PhantomData,
            },
            cx,
        ))
        .children(spec_section(
            "Motherboard",
            board,
            width,
            MIN_TILE_WIDTH,
            cx,
        ))
        .children(spec_section("System", sys, width, MIN_TILE_WIDTH, cx))
        .children(spec_section(
            "Firmware",
            firmware,
            width,
            MIN_TILE_WIDTH,
            cx,
        ))
        .when(!links.is_empty(), |col| {
            let count = links.len();
            let columns: usize = if width >= px(560.) { 2 } else { 1 };
            let scheme = Theme::of(cx);
            col.child(
                div()
                    .flex_none()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .type_emphasized(type_scale::TITLE_MEDIUM)
                            .text_color(scheme.on_surface)
                            .child("Installed hardware"),
                    )
                    .child(div().grid().grid_cols(columns as u16).gap(SEAM).children(
                        links.into_iter().enumerate().map(
                            |(index, (page, label, name, detail, gpu_index))| {
                                div()
                                    .id(("mb-link", index))
                                    .min_w_0()
                                    .px_4()
                                    .py_3()
                                    .bg(scheme.surface_container_high)
                                    .connected(index, count, columns)
                                    .when(index + 1 == count, |tile| {
                                        tile.col_span(last_span(count, columns) as u16)
                                    })
                                    .cursor_pointer()
                                    .hover(|tile| tile.bg(scheme.surface_container_highest))
                                    .on_click(move |_, _, cx| {
                                        AppConfig::update(cx, |app| {
                                            match page {
                                                Page::Cpu => app.cpu.tab = CpuTab::Hardware,
                                                Page::Memory => {
                                                    app.memory.tab = MemoryTab::Hardware;
                                                }
                                                Page::Gpu => {
                                                    if let Some(i) = gpu_index {
                                                        app.gpu.selected = i;
                                                    }
                                                    app.gpu.tab = GpuTab::Hardware;
                                                }
                                                _ => {}
                                            }
                                            app.layout.show_alone(page);
                                        });
                                    })
                                    .flex()
                                    .items_center()
                                    .gap_3()
                                    .child(
                                        Emblem::new(("mb-emb", index), page.icon(), page.shape())
                                            .size(px(40.)),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .child(
                                                div()
                                                    .type_style(type_scale::LABEL_MEDIUM)
                                                    .text_color(scheme.primary)
                                                    .child(label),
                                            )
                                            .child(
                                                div()
                                                    .truncate()
                                                    .type_emphasized(type_scale::TITLE_SMALL)
                                                    .text_color(scheme.on_surface)
                                                    .child(name),
                                            )
                                            .child(
                                                div()
                                                    .truncate()
                                                    .type_style(type_scale::BODY_SMALL)
                                                    .text_color(scheme.on_surface_variant)
                                                    .child(detail),
                                            ),
                                    )
                                    .child(
                                        Icon::new("chevron-right")
                                            .size(px(18.))
                                            .color(scheme.on_surface_variant),
                                    )
                            },
                        ),
                    )),
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_hardware_and_board_brands() {
        assert_eq!(
            detect_brand(Some("AuthenticAMD"), None),
            Some(BrandLogo::Amd)
        );
        assert_eq!(
            detect_brand(Some("GenuineIntel"), None),
            Some(BrandLogo::Intel)
        );
        assert_eq!(detect_brand(Some("NVIDIA"), None), Some(BrandLogo::Nvidia));
        assert_eq!(
            detect_brand(None, Some("AMD Radeon RX 6800 XT")),
            Some(BrandLogo::Amd)
        );
        assert_eq!(
            detect_brand(Some("Micro-Star International Co., Ltd."), None),
            Some(BrandLogo::Msi)
        );
        assert_eq!(
            detect_brand(Some("ASUSTeK COMPUTER INC."), None),
            Some(BrandLogo::Asus)
        );
        assert_eq!(detect_brand(Some("LENOVO"), None), Some(BrandLogo::Lenovo));
        assert_eq!(
            detect_brand(Some("Hewlett-Packard"), None),
            Some(BrandLogo::Hp)
        );
        assert_eq!(detect_brand(Some("HP"), None), Some(BrandLogo::Hp));
        assert_eq!(detect_brand(Some("Chip"), None), None);
        assert_eq!(detect_brand(Some("Unknown"), None), None);
    }
}
