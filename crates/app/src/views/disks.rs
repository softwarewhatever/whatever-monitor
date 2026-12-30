use gpui::{
    App, Context, Div, Entity, IntoElement, Pixels, Render, SharedString, Size, StyleRefinement,
    Subscription, Window, div, prelude::*, px,
};
use monitor_core::{
    Disk, DiskActivity, DiskKind, DiskMetric, DiskSnapshot, Lines, SensorSamples, Ssd, SsdSnapshot,
    SsdWarning,
};
use monitor_design::{ChartStyle, Chip, EmblemState, MetricBar};

use super::{
    chart::{MetricChart, PageChart, Plotted},
    page::{Heading, adaptive, detail_tiles, reading, toggle, toggles},
    temperature::{TemperatureChart, TemperatureSource},
};
use crate::{
    config::{AppConfig, ChartConfig, DisksConfig},
    format,
    hub::{ChartClock, Hub, TopicSubscription},
    layout::Page,
    selection::Selection,
};

/// Shows one disk, chosen in the config. The chart and the bars animate on their own schedules, so
/// each is a cached view.
pub struct DisksPage {
    config: DisksConfig,
    disks: TopicSubscription<DiskSnapshot>,
    ssds: TopicSubscription<SsdSnapshot>,
    chart: Entity<MetricChart<DiskChart>>,
    temperature: Entity<TemperatureChart<DiskTemperature>>,
    volumes: Entity<VolumeBars>,
    _config: Subscription,
}

/// The first one, if the one chosen is not there. It may be unplugged, or not be there yet at a past
/// moment.
fn chosen<'a>(snapshot: &'a DiskSnapshot, config: &DisksConfig) -> Option<&'a Disk> {
    let is_chosen = |disk: &&Disk| Some(&disk.info.name) == config.selected.as_ref();
    let disks = &snapshot.disks;
    disks.iter().find(is_chosen).or_else(|| disks.first())
}

/// What only a solid-state disk has. `None` for the others.
fn ssd_of<'a>(disk: &Disk, ssds: &'a SsdSnapshot) -> Option<&'a Ssd> {
    ssds.ssds.iter().find(|ssd| ssd.info.name == disk.info.name)
}

impl DisksPage {
    /// Fits "4.0 ×4 (4.0 ×4)", the most lanes an SSD has.
    const MIN_DETAIL_WIDTH: Pixels = px(136.);

    pub fn new(cx: &mut Context<Self>) -> Self {
        let config = cx.global::<AppConfig>().disks.clone();
        Self {
            disks: cx.global::<Hub>().clone().subscribe(cx),
            ssds: cx.global::<Hub>().clone().subscribe(cx),
            chart: cx.new(MetricChart::new),
            temperature: cx.new(TemperatureChart::new),
            volumes: cx.new(|cx| VolumeBars::new(config.clone(), cx)),
            config,
            _config: cx.observe_global::<AppConfig>(|this, cx| {
                let config = &cx.global::<AppConfig>().disks;
                if this.config != *config {
                    this.config = config.clone();
                    let config = config.clone();
                    this.volumes.update(cx, |volumes, cx| {
                        volumes.config = config;
                        cx.notify();
                    });
                    cx.notify();
                }
            }),
        }
    }

    fn content(&mut self, size: Size<Pixels>, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let config = &self.config;
        let snapshot = self.disks.latest(cx);
        let disk = snapshot.as_ref().and_then(|disks| chosen(disks, config));
        let busy = disk.and_then(|disk| disk.activity).map(|it| it.busy);
        let ssds = self.ssds.latest(cx);
        let ssd = disk
            .zip(ssds.as_ref())
            .and_then(|(disk, ssds)| ssd_of(disk, ssds));
        let is_ssd = disk.is_some_and(|disk| disk.info.kind == Some(DiskKind::Ssd));
        let has_temperature = snapshot.is_none()
            || is_ssd
                && ssd.is_none_or(|ssd| {
                    ssd.temperature_celsius.is_some() || ssd.temperatures.is_known()
                });
        let volumes_height = disk
            .filter(|_| config.volumes)
            .map_or(px(0.), VolumeBars::height);
        let chart_height =
            MetricChart::<DiskChart>::min_height(cx.global::<AppConfig>(), size.width);
        let style = || StyleRefinement::default().w_full();
        let grid = |selector: &'static str, rows: Vec<(&'static str, SharedString)>| {
            detail_tiles(rows, size.width, Self::MIN_DETAIL_WIDTH, cx)
                .debug_selector(move || selector.into())
        };

        div()
            .id("disks")
            .debug_selector(|| "disks-page".into())
            .size_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                Heading {
                    page: Page::Disks,
                    state: EmblemState::of_load(busy),
                    details: snapshot.iter().flat_map(|_| summary(disk)).collect(),
                    value: Some(
                        reading(cx)
                            .child(format::percent(busy, 0))
                            .into_any_element(),
                    ),
                }
                .element(size.width, cx),
            )
            .children(
                snapshot
                    .as_ref()
                    .zip(disk)
                    .filter(|(disks, _)| disks.disks.len() > 1)
                    .map(|(disks, shown)| Self::chooser(disks, shown)),
            )
            .child(Self::toggles(config, is_ssd, has_temperature))
            .when(config.chart.shown, |page| {
                page.child(
                    self.chart
                        .clone()
                        .cached(style().flex_1().min_h(chart_height)),
                )
            })
            .when(config.temperature && has_temperature, |page| {
                page.child(TemperatureChart::element(
                    &self.temperature,
                    !config.chart.shown,
                ))
            })
            .when(volumes_height > px(0.), |page| {
                page.child(
                    self.volumes
                        .clone()
                        .cached(style().flex_none().h(volumes_height)),
                )
            })
            .when(config.details, |page| {
                page.children(disk.map(|disk| grid("disk-details", activity_rows(disk.activity))))
            })
            .when(config.health, |page| {
                page.children(ssd.map(|ssd| grid("disk-health", health_rows(ssd))))
            })
    }

    fn chooser(snapshot: &DiskSnapshot, shown: &Disk) -> Div {
        toggles(snapshot.disks.iter().enumerate().map(|(index, disk)| {
            let name = disk.info.name.clone();
            let label = disk.info.model.as_ref().unwrap_or(&name).clone();
            div()
                .min_w_0()
                .debug_selector(|| format!("disk-{name}"))
                .child(
                    Chip::new(("disk", index), label)
                        .filter(name == shown.info.name)
                        .on_click(move |_, _, cx| {
                            let name = name.clone();
                            AppConfig::update(cx, |app| app.disks.selected = Some(name));
                        }),
                )
        }))
    }

    fn toggles(config: &DisksConfig, is_ssd: bool, has_temperature: bool) -> Div {
        let chart = config.chart;
        let has_chart = chart.shown || (has_temperature && config.temperature);
        // Each with whether it changes anything as things are.
        let all = [
            (
                true,
                toggle("Chart", chart.shown, |app, on| {
                    app.disks.chart.shown = on;
                }),
            ),
            (
                has_chart,
                toggle("Grid", chart.grid, |app, on| app.disks.chart.grid = on),
            ),
            (
                has_chart,
                toggle("Dots", chart.dots, |app, on| app.disks.chart.dots = on),
            ),
            (
                has_temperature,
                toggle("Temperature", config.temperature, |app, on| {
                    app.disks.temperature = on;
                }),
            ),
            (
                true,
                toggle("Volumes", config.volumes, |app, on| app.disks.volumes = on),
            ),
            (
                true,
                toggle("Details", config.details, |app, on| app.disks.details = on),
            ),
            (
                is_ssd,
                toggle("Health", config.health, |app, on| app.disks.health = on),
            ),
        ];
        toggles(
            all.into_iter()
                .filter(|(is_useful, _)| *is_useful)
                .map(|(_, toggle)| toggle),
        )
    }
}

impl Render for DisksPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        adaptive(cx, Self::content)
    }
}

/// The lines under the title.
fn summary(disk: Option<&Disk>) -> [SharedString; 2] {
    let Some(disk) = disk else {
        return ["No disk found".into(), "".into()];
    };
    let speed = |bytes: fn(&DiskActivity) -> u64| match &disk.activity {
        Some(activity) => format::bytes_per_second(bytes(activity)),
        None => "–".into(),
    };
    let speeds = format!(
        "Reading {} · Writing {}",
        speed(|activity| activity.reads.bytes),
        speed(|activity| activity.writes.bytes)
    );
    [format::disk_info(&disk.info), speeds.into()]
}

/// What was not measured shows a dash, so that the others stay in place.
fn activity_rows(activity: Option<DiskActivity>) -> Vec<(&'static str, SharedString)> {
    let value = |value: Option<f32>, decimals: usize, unit: &str| match value {
        Some(value) => format!("{value:.decimals$}{unit}").into(),
        None => "–".into(),
    };
    let (reads, writes) = (activity.map(|it| it.reads), activity.map(|it| it.writes));
    vec![
        ("Reads", value(reads.map(|it| it.requests), 0, "/s")),
        ("Writes", value(writes.map(|it| it.requests), 0, "/s")),
        (
            "Read time",
            value(reads.and_then(|it| it.latency), 2, " ms"),
        ),
        (
            "Write time",
            value(writes.and_then(|it| it.latency), 2, " ms"),
        ),
        (
            "Requests at once",
            value(activity.map(|it| it.queue), 2, ""),
        ),
    ]
}

/// Without what this disk does not report.
fn health_rows(ssd: &Ssd) -> Vec<(&'static str, SharedString)> {
    let temperature = ssd.temperature_celsius.map(|celsius| {
        let value = match ssd.info.temperature_limit_celsius {
            Some(limit) => format!("{celsius:.0} of {limit:.0} °C"),
            None => format!("{celsius:.0} °C"),
        };
        ("Temperature", value.into())
    });
    let health = ssd.health.as_ref();
    let percent = |label, value: Option<f32>| Some((label, format::percent(Some(value?), 0)));
    let bytes = |label, value: Option<u64>| Some((label, format::bytes(value?)));
    let count = |label, value: Option<u64>, unit: &str| {
        let value = value?;
        Some((label, format!("{value}{unit}").into()))
    };
    let condition = health.map(|health| {
        let warnings: Vec<_> = health.warnings.iter().copied().map(warning_label).collect();
        let condition = if warnings.is_empty() {
            "No warnings".into()
        } else {
            warnings.join(", ").into()
        };
        ("Condition", condition)
    });
    let unknown = Default::default();
    let known = health.unwrap_or(&unknown);
    [
        condition,
        temperature,
        percent("Life used", known.wear),
        percent("Spare space", known.spare),
        bytes("Data written", known.written),
        bytes("Data read", known.read),
        count("Time on", known.hours_on, " h"),
        count("Times turned on", known.power_cycles, ""),
        count("Sudden power cuts", known.unsafe_shutdowns, ""),
        count("Data errors", known.media_errors, ""),
        ssd.pcie.map(|links| {
            let [current, max] = [links.current, links.max].map(format::pcie);
            ("PCIe (max)", format!("{current} ({max})").into())
        }),
        ssd.info
            .firmware
            .clone()
            .map(|firmware| ("Firmware", firmware.into())),
        known
            .updated
            .map(|time| ("Condition checked", format::moment(time))),
    ]
    .into_iter()
    .flatten()
    .collect()
}

fn warning_label(warning: SsdWarning) -> &'static str {
    match warning {
        SsdWarning::LowSpare => "Little spare space",
        SsdWarning::Temperature => "Too hot or cold",
        SsdWarning::Degraded => "Unreliable",
        SsdWarning::ReadOnly => "Read-only",
        SsdWarning::CacheBackup => "Cache unprotected",
        SsdWarning::Failing => "About to fail",
        SsdWarning::Other => "Unknown warning",
    }
}

impl Plotted for DiskMetric {
    fn label(self) -> &'static str {
        match self {
            Self::Busy => "Busy",
            Self::Space => "Space used",
            Self::Waiting => "Waiting for I/O",
        }
    }

    fn color_slot(self) -> usize {
        match self {
            Self::Busy => 0,
            Self::Space => 1,
            Self::Waiting => 2,
        }
    }
}

/// The history of the disk chosen.
pub struct DiskChart;

impl PageChart for DiskChart {
    const NAME: &'static str = "DiskChart";
    type Snapshot = DiskSnapshot;
    type Metric = DiskMetric;
    const BASE: &'static [DiskMetric] = &[DiskMetric::Busy];

    fn config(app: &AppConfig) -> (ChartConfig, Selection<DiskMetric>) {
        (app.disks.chart, app.disks.metrics)
    }

    fn selection(app: &mut AppConfig) -> &mut Selection<DiskMetric> {
        &mut app.disks.metrics
    }

    fn style(app: &mut AppConfig) -> &mut ChartStyle {
        &mut app.disks.chart.style
    }

    fn lines<'a>(disks: &'a DiskSnapshot, app: &AppConfig) -> Option<(&'a Lines<DiskMetric>, u64)> {
        let disk = chosen(disks, &app.disks)?;
        Some((&disk.history, disks.history_end))
    }
}

/// How hot the disk chosen is.
pub struct DiskTemperature {
    /// Says which disk is shown.
    disks: TopicSubscription<DiskSnapshot>,
    ssds: TopicSubscription<SsdSnapshot>,
}

impl TemperatureSource for DiskTemperature {
    const NAME: &'static str = "DiskTemperature";
    const SECONDS: usize = SsdSnapshot::EVERY.as_secs() as usize;

    fn new(cx: &mut Context<TemperatureChart<Self>>) -> Self {
        let hub = cx.global::<Hub>().clone();
        Self {
            disks: hub.subscribe(cx),
            ssds: hub.subscribe(cx),
        }
    }

    fn config(app: &AppConfig) -> ChartConfig {
        ChartConfig {
            style: app.disks.temperature_style,
            ..app.disks.chart
        }
    }

    fn style(app: &mut AppConfig) -> &mut ChartStyle {
        &mut app.disks.temperature_style
    }

    fn clock(&self, cx: &App) -> ChartClock {
        self.ssds.clock(cx)
    }

    fn temperatures(&self, cx: &App) -> Option<(SensorSamples, Option<f32>)> {
        let (disks, ssds) = (self.disks.latest(cx)?, self.ssds.latest(cx)?);
        let ssd = ssd_of(chosen(&disks, &cx.global::<AppConfig>().disks)?, &ssds)?;
        Some((ssd.temperatures.clone(), ssd.temperature_celsius))
    }
}

/// How full each volume of the disk is, one per line.
struct VolumeBars {
    config: DisksConfig,
    disks: TopicSubscription<DiskSnapshot>,
}

impl VolumeBars {
    const GAP: Pixels = px(12.);

    fn new(config: DisksConfig, cx: &mut Context<Self>) -> Self {
        Self {
            config,
            disks: cx.global::<Hub>().clone().subscribe(cx),
        }
    }

    /// A cached view is not measured, so its parent must know.
    fn height(disk: &Disk) -> Pixels {
        let count = volume_bars(disk).len();
        MetricBar::HEIGHT * count as f32 + Self::GAP * count.saturating_sub(1) as f32
    }
}

/// Without those whose space is not known.
fn volume_bars(disk: &Disk) -> Vec<MetricBar> {
    let volumes = disk.volumes.iter();
    volumes
        .filter_map(|volume| {
            let space = volume.space?;
            let mount_point = SharedString::from(volume.mount_point.clone());
            Some(MetricBar::new(
                mount_point.clone(),
                mount_point,
                format!(
                    "{} of {}",
                    format::bytes(space.used),
                    format::bytes(space.total)
                ),
                format::fraction(space.used, space.total),
            ))
        })
        .collect()
}

impl Render for VolumeBars {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        super::testing::count_render("VolumeBars");
        let snapshot = self.disks.latest(cx);
        let disk = snapshot
            .as_ref()
            .and_then(|disks| chosen(disks, &self.config));
        div()
            .debug_selector(|| "disk-volumes".into())
            .w_full()
            .flex()
            .flex_col()
            .gap(Self::GAP)
            .children(disk.map(volume_bars).into_iter().flatten())
    }
}

#[cfg(test)]
mod tests {
    use gpui::{TestAppContext, VisualTestContext, size};
    use monitor_core::SsdHealth;

    use super::*;
    use crate::{
        backend::EventReceiver,
        views::{
            RootView,
            testing::{click, fake_app, fake_disks, fake_ssds, take_renders},
        },
    };

    fn show_page(cx: &mut TestAppContext) {
        cx.update(|cx| AppConfig::update(cx, |app| app.layout.show_alone(Page::Disks)));
    }

    /// The page needs both of its topics.
    fn deliver(hub: &Hub, events: &EventReceiver, cx: &mut VisualTestContext) {
        for _ in 0..2 {
            cx.update(|_, cx| hub.deliver_next(events, cx));
        }
        cx.run_until_parked();
    }

    #[gpui::test]
    fn the_volumes_get_the_height_they_need(cx: &mut TestAppContext) {
        let (hub, _engine, wakes) = cx.update(fake_app);
        show_page(cx);
        let (_root, cx) = cx.add_window_view(RootView::new);
        deliver(&hub, &wakes, cx);
        for width in [1200., 400.] {
            // Tall enough not to scroll.
            cx.simulate_resize(size(px(width), px(1600.)));
            cx.run_until_parked();
            let volumes = cx.debug_bounds("disk-volumes").unwrap();
            let details = cx.debug_bounds("disk-details").unwrap();
            assert_eq!(volumes.size.height, px(72.), "{width} px wide");
            assert_eq!(volumes.bottom() + px(16.), details.top(), "{width} px wide");
        }
    }

    #[gpui::test]
    fn the_toggles_and_the_chooser_change_what_is_shown(cx: &mut TestAppContext) {
        let (hub, _engine, wakes) = cx.update(fake_app);
        show_page(cx);
        let (_root, cx) = cx.add_window_view(RootView::new);
        deliver(&hub, &wakes, cx);
        for (toggle, part) in [
            ("toggle-Volumes", "disk-volumes"),
            ("toggle-Details", "disk-details"),
            ("toggle-Health", "disk-health"),
            ("toggle-Chart", "DiskChart"),
        ] {
            assert!(cx.debug_bounds(part).is_some(), "{part}");
            click(toggle, cx);
            assert!(cx.debug_bounds(part).is_none(), "{part}");
            click(toggle, cx);
        }

        // The second disk has no volumes, and is not known to be solid-state.
        click("disk-sda", cx);
        let selected = cx.update(|_, cx| cx.global::<AppConfig>().disks.selected.clone());
        assert_eq!(selected.as_deref(), Some("sda"));
        for part in ["disk-volumes", "disk-health", "toggle-Health"] {
            assert!(cx.debug_bounds(part).is_none(), "{part}");
        }
    }

    #[gpui::test]
    fn an_animation_frame_rebuilds_only_its_own_view(cx: &mut TestAppContext) {
        let (hub, _engine, wakes) = cx.update(fake_app);
        show_page(cx);
        let (root, cx) = cx.add_window_view(RootView::new);
        deliver(&hub, &wakes, cx);
        let page = root.read_with(cx, |root, cx| root.workspace.read(cx).view(Page::Disks));
        let page = page.unwrap().downcast::<DisksPage>().unwrap();
        let volumes = page.read_with(cx, |page, _| page.volumes.clone());
        take_renders();
        volumes.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        assert_eq!(take_renders(), [("VolumeBars", 1)].into());
    }

    #[test]
    fn a_disk_that_is_gone_is_replaced_by_the_first() {
        let mut config = AppConfig::default().disks;
        let snapshot = fake_disks();
        let name = |config: &DisksConfig| &*chosen(&snapshot, config).unwrap().info.name;
        assert_eq!(name(&config), "nvme0n1");
        config.selected = Some("sda".into());
        assert_eq!(name(&config), "sda");
        config.selected = Some("sdb".into());
        assert_eq!(name(&config), "nvme0n1");
        assert!(chosen(&DiskSnapshot::default(), &config).is_none());
    }

    #[test]
    fn unmeasured_readings_are_not_shown_as_zero() {
        assert!(activity_rows(None).iter().all(|(_, value)| value == "–"));
        let mut disk = fake_disks().disks.remove(0);
        for (label, value) in activity_rows(disk.activity) {
            assert_eq!(value == "–", label.ends_with("time"), "{label}");
        }
        disk.volumes[0].space = None;
        assert_eq!(volume_bars(&disk).len(), 1);
        assert_eq!(health_rows(&Ssd::default()), []);
    }

    #[test]
    fn warnings_are_spelled_out() {
        let mut ssd = fake_ssds().ssds.remove(0);
        let condition = |ssd: &Ssd| health_rows(ssd)[0].1.clone();
        assert_eq!(condition(&ssd), "No warnings");
        ssd.health = Some(SsdHealth {
            warnings: vec![SsdWarning::LowSpare, SsdWarning::ReadOnly],
            ..Default::default()
        });
        assert_eq!(condition(&ssd), "Little spare space, Read-only");
    }
}
