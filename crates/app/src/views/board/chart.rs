use gpui::{
    AnyElement, Context, Entity, IntoElement, Pixels, Render, SharedString, Size, Subscription,
    Window, div, prelude::*, px, transparent_black,
};
use monitor_design::{Icon, Series, Theme, Track, TypeScaleExt, corner, series_color, type_scale};

use super::{picker::ReadingPicker, sources::Sources};
use crate::{
    board::{Block, Scale},
    config::{AppConfig, ChartConfig},
    format,
    views::{
        chart::{Axes, Legend, overlaid_chart},
        disks::DiskTemperature,
        page::adaptive,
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
}

impl BlockChart {
    pub fn new(block: u32, picker: Entity<ReadingPicker>, cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            block,
            sources: Sources::default(),
            picker,
            _config: cx.observe_global::<AppConfig>(Self::follow_config),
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
                Some(block) => self.chart(&block, size, config, cx),
                None => invitation(cx),
            })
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
        let mut tracks: Vec<(&'static str, u64, Vec<Series>)> = Vec::new();
        let mut names = Vec::new();
        for line in block.lines() {
            let color = if is_alone {
                Theme::of(cx).primary
            } else {
                series_color(line.color, cx)
            };
            let measured = self.sources.measured(&line.reading, cx);
            let latest = measured.as_ref().and_then(|measured| measured.latest());
            let latest = match scale {
                Scale::Percent => format::percent(latest, 0),
                Scale::Celsius | Scale::DiskCelsius => format::celsius(latest),
            };
            names.push((self.sources.name(&line.reading, cx), latest, color));

            let Some(measured) = measured else { continue };
            let series = if is_alone {
                Series::area(measured.samples, color)
            } else {
                Series::line(measured.samples, color)
            };
            match tracks.iter_mut().find(|(name, ..)| *name == measured.track) {
                Some((.., lines)) => lines.push(series),
                None => tracks.push((measured.track, measured.end, vec![series])),
            }
        }

        let fitting = Legend::fitting(names.len(), size);
        if fitting < names.len() {
            let kept = fitting.saturating_sub(1);
            let more: SharedString = format!("+{} more", names.len() - kept).into();
            names.truncate(kept);
            names.push((more, SharedString::default(), transparent_black()));
        }
        let tracks = tracks
            .into_iter()
            .map(|(name, end, series)| Track::new(name, series, end));
        let axes = match scale {
            Scale::Percent => Axes::PERCENT,
            Scale::Celsius => Axes::CELSIUS,
            Scale::DiskCelsius => DiskTemperature::AXES,
        };
        let legend = Legend::render(names, size.width, cx);
        overlaid_chart(tracks.collect(), Some(legend), config, axes, cx).into_any_element()
    }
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
