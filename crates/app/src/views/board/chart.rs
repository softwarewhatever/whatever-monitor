use gpui::{
    AnyElement, Context, Entity, Hsla, IntoElement, Pixels, Render, SharedString, Size,
    Subscription, Window, div, prelude::*, px, transparent_black,
};
use monitor_core::{ExternalSourcesSnapshot, Recordable};
use monitor_design::{
    Icon, Series, Status, Theme, Track, TypeScaleExt, corner, series_color, type_scale,
};

use super::{picker::ReadingPicker, sources::Sources};
use crate::{
    board::{Block, Reading, Scale},
    config::{AppConfig, ChartConfig},
    servers::ServerManager,
    views::{
        chart::{Axes, Legend, Measured, PADDING, overlaid_chart},
        disks::DiskTemperature,
        page::adaptive,
        source_chart::plot,
        status::{status, status_chart},
        temperature::TemperatureSource,
    },
};

/// What one block of the board shows. A click on it opens the picker to choose that.
///
/// It is redrawn on every frame while it slides, so cache it.
pub struct BlockChart {
    block: u32,
    sources: Sources,
    picker: Entity<ReadingPicker>,
    _config: Subscription,
    /// Another machine may come within reach.
    _servers: Subscription,
}

impl BlockChart {
    pub fn new(block: u32, picker: Entity<ReadingPicker>, cx: &mut Context<Self>) -> Self {
        let servers = ServerManager::global(cx);
        let mut this = Self {
            block,
            sources: Sources::default(),
            picker,
            _config: cx.observe_global::<AppConfig>(Self::follow_config),
            _servers: cx.observe(&servers, |this, _, cx| this.follow_config(cx)),
        };
        this.follow_config(cx);
        this
    }

    /// Keeps only the subscriptions that it needs.
    fn follow_config(&mut self, cx: &mut Context<Self>) {
        let block = cx.global::<AppConfig>().board.block(self.block).cloned();
        self.sources.follow(block.as_ref(), cx);
        cx.notify();
    }

    fn content(&mut self, size: Size<Pixels>, cx: &mut Context<Self>) -> AnyElement {
        let id = self.block;
        let board = &cx.global::<AppConfig>().board;
        let config = ChartConfig {
            shown: true,
            grid: board.grid,
            dots: board.dots,
        };
        let block = board.block(id).filter(|block| !block.lines().is_empty());
        let picker = self.picker.clone();
        div()
            .id("block")
            .debug_selector(|| format!("block-{id}"))
            .size_full()
            .cursor_pointer()
            .on_click(move |event, window, cx| {
                picker.update(cx, |picker, cx| {
                    picker.show(id, event.position(), window, cx);
                });
            })
            .child(match block.cloned() {
                Some(block) if block.scale() == Some(Scale::Status) => {
                    self.statuses(&block, size, cx)
                }
                Some(block) => self.chart(&block, size, config, cx),
                None => invitation(cx),
            })
            .into_any_element()
    }

    /// What is up or down. As lines, those of several would lie on each other.
    fn statuses(&self, block: &Block, size: Size<Pixels>, cx: &Context<Self>) -> AnyElement {
        let names = self.sources.names_apart(block, cx);
        let lines: Vec<_> = block
            .lines()
            .iter()
            .map(|line| (line, self.sources.measured(line, cx)))
            .collect();
        let seconds = lines
            .iter()
            .filter_map(|(_, past)| Some(past.as_ref()?.seconds));
        // Until something is known, whatever it will be.
        let recorded = ExternalSourcesSnapshot::RECORD_EVERY.as_secs() as usize;
        let seconds = seconds.max().unwrap_or(recorded);
        let statuses = lines
            .into_iter()
            .zip(names)
            .map(|((line, past), (place, name))| {
                let past = past.map(|past| past.lowest_every(seconds));
                let id = format!("{} {:?}", line.machine, line.reading);
                let value = self.sources.value(line, cx);
                Status {
                    place,
                    ..status(id, name, value, past.as_ref())
                }
            });
        let inner = size.map(|side| side - PADDING * 2.);
        div()
            .size_full()
            .p(PADDING)
            .rounded(corner::L)
            .overflow_hidden()
            .bg(Theme::of(cx).surface_container)
            .child(status_chart(statuses.collect(), inner, seconds))
            .into_any_element()
    }

    fn chart(
        &self,
        block: &Block,
        size: Size<Pixels>,
        config: ChartConfig,
        cx: &Context<Self>,
    ) -> AnyElement {
        let scale = block.scale().unwrap_or(Scale::Percent);
        // Alone, a line needs no color of its own and follows the theme, as on the other pages.
        let is_alone = block.lines().len() == 1;
        let mut lines = Vec::new();
        let mut names = Vec::new();
        for (line, name) in block.lines().iter().zip(self.sources.names(block, cx)) {
            let color = if is_alone {
                Theme::of(cx).primary
            } else {
                series_color(line.color, cx)
            };
            names.push((name, self.sources.latest(line, cx), color));
            let measured = self.sources.measured(line, cx);
            lines.extend(measured.map(|measured| (measured, color)));
        }

        let fitting = Legend::fitting(names.len(), size);
        if fitting < names.len() {
            let kept = fitting.saturating_sub(1);
            let more: SharedString = format!("+{} more", names.len() - kept).into();
            names.truncate(kept);
            names.push((more, SharedString::default(), transparent_black()));
        }
        let (tracks, axes) = match scale {
            // It has no axis: see `statuses`.
            Scale::Percent | Scale::Status => (tracks(lines, is_alone), Axes::PERCENT),
            Scale::Celsius => (tracks(lines, is_alone), Axes::CELSIUS),
            Scale::DiskCelsius => (tracks(lines, is_alone), DiskTemperature::AXES),
            Scale::Amount { unit, .. } => {
                plot(lines, has_several_metrics(block), unit.map(Into::into))
            }
        };
        let legend = Legend::render(names, size.width, cx);
        overlaid_chart(tracks, Some(legend), config, axes, cx).into_any_element()
    }
}

/// Of lines that go from 0 to 100.
fn tracks(lines: Vec<(Measured, Hsla)>, is_alone: bool) -> Vec<Track> {
    let mut tracks: Vec<(SharedString, u64, Vec<Series>)> = Vec::new();
    for (line, color) in lines {
        let series = if is_alone {
            Series::area(line.samples, color)
        } else {
            Series::line(line.samples, color)
        };
        match tracks.iter_mut().find(|(name, ..)| *name == line.track) {
            Some((.., lines)) => lines.push(series),
            None => tracks.push((line.track, line.end, vec![series])),
        }
    }
    tracks
        .into_iter()
        .map(|(name, end, series)| Track::new(name, series, end))
        .collect()
}

/// Whether the lines, all of sources, may have nothing in common but their unit.
fn has_several_metrics(block: &Block) -> bool {
    let mut metrics = block.lines().iter().map(|line| match &line.reading {
        Reading::Source { metric, .. } => Some(metric),
        _ => None,
    });
    let first = metrics.next();
    metrics.any(|metric| Some(metric) != first)
}

/// What an empty block shows.
fn invitation(cx: &Context<BlockChart>) -> AnyElement {
    let scheme = Theme::of(cx);
    div()
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap_2()
        .rounded(corner::L)
        .border_1()
        .border_dashed()
        .border_color(scheme.outline_variant)
        .text_color(scheme.on_surface_variant)
        .hover(|area| area.bg(scheme.surface_container_highest))
        .child(Icon::new("plus").size(px(28.)).color(scheme.primary))
        .child(
            div()
                .type_style(type_scale::BODY_MEDIUM)
                .child("Choose what to show"),
        )
        .into_any_element()
}

impl Render for BlockChart {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        crate::views::testing::count_render("BlockChart");
        adaptive(cx, Self::content)
    }
}
