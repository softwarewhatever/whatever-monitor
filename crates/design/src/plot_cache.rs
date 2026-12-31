//! Caches a [`Sparkline`](crate::Sparkline)'s rendered strip as a [`RenderImage`] so sliding
//! frames draw a single textured quad instead of re-running GPUI's per-pixel path winding shader
//! across every curve on every frame.
//!
//! On 1× displays (`scale_factor < 1.5`), four quarter-pixel phases (`0.0`, `+0.25`, `+0.5`,
//! `+0.75` device px) are baked once per sample so high-refresh sliding advances smoothly despite
//! GPUI snapping image bounds to integer device pixels. On HiDPI displays, two phases (at ~2×) or
//! one phase (at ≥2.5×) already reach sub-0.33 logical pixel steps.

use std::{sync::Arc, time::Duration};

use gpui::{
    App, Bounds, Corners, Entity, Hsla, Pixels, RenderImage, Rgba, Window, point, px, size,
};
use gpui_m3::theme::alpha;
use image::{Frame, RgbaImage};
use tiny_skia::{
    BlendMode, Color, FillRule, LineCap, LineJoin, Paint, PathBuilder, Pixmap, Rect, Stroke,
    Transform,
};

use crate::{
    ChartStyle,
    plot_paint::{Geometry, levels, paint_spot, paint_spot_dot},
    sparkline::{Look, MARGIN, Series},
};

/// Upper bound per pixmap axis; larger charts fall back to vector paths.
const MAX_PIXMAP_SIDE: u32 = 4096;

#[derive(Debug, Clone)]
struct SeriesKey {
    samples: Arc<[Option<f32>]>,
    color: [u32; 4],
    opacity: u32,
    width: u32,
    dot_radius: u32,
    filled: bool,
    is_beside: bool,
}

impl SeriesKey {
    fn of(series: &Series) -> Self {
        Self {
            samples: series.samples.clone(),
            color: [
                series.color.h.to_bits(),
                series.color.s.to_bits(),
                series.color.l.to_bits(),
                series.color.a.to_bits(),
            ],
            opacity: series.opacity.to_bits(),
            width: f32::from(series.width).to_bits(),
            dot_radius: f32::from(series.dot_radius).to_bits(),
            filled: series.filled,
            is_beside: series.is_beside,
        }
    }
}

impl PartialEq for SeriesKey {
    fn eq(&self, other: &Self) -> bool {
        let same_meta = self.color == other.color
            && self.opacity == other.opacity
            && self.width == other.width
            && self.dot_radius == other.dot_radius
            && self.filled == other.filled
            && self.is_beside == other.is_beside;
        if !same_meta {
            return false;
        }
        Arc::ptr_eq(&self.samples, &other.samples) || samples_eq(&self.samples, &other.samples)
    }
}

fn samples_eq(a: &[Option<f32>], b: &[Option<f32>]) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b)
            .all(|(x, y)| x.map(f32::to_bits) == y.map(f32::to_bits))
}

#[derive(Clone, PartialEq)]
struct StripKey {
    plot_width: u32,
    plot_height: u32,
    steps: u32,
    scale: u32,
    extra_left: u32,
    pad_right: u32,
    phases: u8,
    style: ChartStyle,
    dots: bool,
    series: Vec<SeriesKey>,
}

struct CachedStrip {
    key: StripKey,
    image: Arc<RenderImage>,
    pix_w: u32,
    pix_h: u32,
}

/// Keyed element state holding the most recently rasterized strip for one chart.
#[derive(Default)]
pub(crate) struct ChartStrip {
    entry: Option<CachedStrip>,
}

/// How many subpixel phases to bake for `scale_factor`.
pub(crate) fn phase_count(slides: bool, smooth: bool, scale_factor: f32) -> u8 {
    if !slides || !smooth {
        return 1;
    }
    if scale_factor < 1.5 {
        4
    } else if scale_factor < 2.5 {
        2
    } else {
        1
    }
}

/// Maps a continuous device-pixel x origin to an integer device-pixel origin and subpixel phase
/// frame index (`phase / phases` device pixels).
pub(crate) fn snap_phase(dev_x: f32, phases: u8) -> (i32, usize) {
    let phases = i32::from(phases.max(1));
    if phases == 1 {
        (dev_x.round() as i32, 0)
    } else {
        let steps = (dev_x * phases as f32).round() as i32;
        (steps.div_euclid(phases), steps.rem_euclid(phases) as usize)
    }
}

/// Room at each side of the plot for what sticks out of it.
fn side_room(plot: Bounds<Pixels>, steps: f32) -> Pixels {
    (plot.size.width / steps * 0.5).max(MARGIN) + px(2.)
}

/// How far the strip starts to the left of the plot, with the samples that are still to slide in.
fn room_at_left(plot: Bounds<Pixels>, steps: f32, max_pending: f32, slides: bool) -> Pixels {
    let side = side_room(plot, steps);
    if slides {
        plot.size.width / steps * max_pending + side
    } else {
        side
    }
}

/// How long until a strip that slides to the left at `speed` samples per second is drawn elsewhere.
/// Never longer than it takes to arrive.
pub(crate) fn until_moved(
    plot: Bounds<Pixels>,
    steps: f32,
    pending: f32,
    max_pending: f32,
    speed: f32,
    phases: u8,
    scale: f32,
) -> Duration {
    let step = f32::from(plot.size.width) / steps * scale;
    if pending <= 0. || speed <= 0. || step <= 0. {
        return Duration::ZERO;
    }
    let left = plot.left() - room_at_left(plot, steps, max_pending, true);
    let position = (f32::from(left) * scale + step * pending) * f32::from(phases.max(1));
    // `snap_phase` rounds, so it changes halfway between two phases.
    let distance = position - (position.round() - 0.5);
    let to_next = distance / (step * speed * f32::from(phases.max(1)));
    Duration::from_secs_f32(to_next.min(pending / speed).max(0.))
}

/// Paints `tracks` using a cached [`RenderImage`] strip when all tracks share the same `pending`
/// offset. Returns `false` if the caller should fall back to vector path rendering.
#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_cached(
    cache: &Entity<ChartStrip>,
    tracks: &[(Vec<Series>, f32)],
    plot: Bounds<Pixels>,
    steps: f32,
    fills_slots: bool,
    max_pending: f32,
    slides: bool,
    phases: u8,
    style: ChartStyle,
    dots: bool,
    spot: Option<usize>,
    spot_color: Hsla,
    window: &mut Window,
    cx: &mut App,
) -> bool {
    let Some(&(_, pending)) = tracks.first() else {
        return true;
    };
    if tracks
        .iter()
        .any(|(_, other)| (*other - pending).abs() > 1e-4)
    {
        return false;
    }
    let scale = window.scale_factor();
    if scale <= 0. || !scale.is_finite() || plot.size.width <= px(0.) || plot.size.height <= px(0.)
    {
        return false;
    }

    let step = plot.size.width / steps;
    let extra_left = room_at_left(plot, steps, max_pending, slides);
    let pad_right = side_room(plot, steps);
    let strip_width = plot.size.width + extra_left + pad_right;
    let strip_height = plot.size.height + MARGIN * 2.;
    let pix_w = (f32::from(strip_width) * scale).ceil() as u32 + u32::from(phases > 1);
    let pix_h = (f32::from(strip_height) * scale).ceil() as u32;
    if pix_w == 0 || pix_h == 0 || pix_w > MAX_PIXMAP_SIDE || pix_h > MAX_PIXMAP_SIDE {
        return false;
    }

    let all_series: Vec<&Series> = tracks.iter().flat_map(|(series, _)| series).collect();
    if all_series.is_empty() {
        return true;
    }

    let key = StripKey {
        plot_width: f32::from(plot.size.width).to_bits(),
        plot_height: f32::from(plot.size.height).to_bits(),
        steps: steps.to_bits(),
        scale: scale.to_bits(),
        extra_left: f32::from(extra_left).to_bits(),
        pad_right: f32::from(pad_right).to_bits(),
        phases,
        style,
        dots,
        series: all_series.iter().map(|s| SeriesKey::of(s)).collect(),
    };

    let (image, pix_w, pix_h) = {
        let hit = cache
            .read(cx)
            .entry
            .as_ref()
            .filter(|entry| entry.key == key)
            .map(|entry| (entry.image.clone(), entry.pix_w, entry.pix_h));
        match hit {
            Some(cached) => cached,
            None => {
                let local_geometry = Geometry {
                    plot: Bounds::new(point(extra_left, MARGIN), plot.size),
                    steps,
                    pending: 0.,
                    fills_slots,
                };
                let Some(image) = rasterize_strip(
                    &all_series,
                    local_geometry,
                    style,
                    dots,
                    scale,
                    phases,
                    pix_w,
                    pix_h,
                ) else {
                    return false;
                };
                let old = cache.update(cx, |state, _| {
                    state
                        .entry
                        .replace(CachedStrip {
                            key,
                            image: image.clone(),
                            pix_w,
                            pix_h,
                        })
                        .map(|prev| prev.image)
                });
                if let Some(old) = old {
                    let _ = window.drop_image(old);
                }
                (image, pix_w, pix_h)
            }
        }
    };

    let geometry = Geometry {
        plot,
        steps,
        pending,
        fills_slots,
    };
    let spot_over_strip = matches!(
        style,
        ChartStyle::Bars | ChartStyle::Stacked | ChartStyle::Dense
    );
    if !spot_over_strip && let Some(age) = spot {
        paint_spot(&geometry, age, spot_color, window);
    }

    let origin_x = plot.left() - extra_left + step * pending;
    let origin_y = plot.top() - MARGIN;
    let (snapped_x, frame_index) = snap_phase(f32::from(origin_x) * scale, phases);
    let snapped_y = (f32::from(origin_y) * scale).round() as i32;
    let image_bounds = Bounds::new(
        point(px(snapped_x as f32 / scale), px(snapped_y as f32 / scale)),
        size(px(pix_w as f32 / scale), px(pix_h as f32 / scale)),
    );
    if window
        .paint_image(
            image_bounds,
            image_bounds,
            Corners::default(),
            image,
            frame_index,
            false,
        )
        .is_err()
    {
        return false;
    }

    if spot_over_strip && let Some(age) = spot {
        paint_spot(&geometry, age, spot_color, window);
    }

    if let Some(age) = spot {
        for series in &all_series {
            if matches!(series.look(style), Look::Line { .. }) {
                paint_spot_dot(series, &geometry, age, window);
            }
        }
    }
    true
}

#[allow(clippy::too_many_arguments)]
fn rasterize_strip(
    series: &[&Series],
    geometry: Geometry,
    style: ChartStyle,
    dots: bool,
    scale: f32,
    phases: u8,
    pix_w: u32,
    pix_h: u32,
) -> Option<Arc<RenderImage>> {
    let mut frames = Vec::with_capacity(phases as usize);
    let divisor = f32::from(phases.max(1));
    for phase in 0..phases {
        let mut pixmap = Pixmap::new(pix_w, pix_h)?;
        let phase_x = f32::from(phase) / divisor;
        let transform = Transform::from_scale(scale, scale).post_translate(phase_x, 0.);
        draw_all(series, geometry, style, dots, transform, &mut pixmap);
        frames.push(pixmap_to_frame(pixmap)?);
    }
    Some(Arc::new(RenderImage::new(frames)))
}

fn pixmap_to_frame(pixmap: Pixmap) -> Option<Frame> {
    let width = pixmap.width();
    let height = pixmap.height();
    let mut data = pixmap.take();
    // Convert tiny-skia's premultiplied RGBA into GPUI's straight-alpha BGRA.
    for pixel in data.as_chunks_mut::<4>().0 {
        let a = pixel[3];
        if a == 0 {
            continue;
        }
        let (r, g, b) = (pixel[0], pixel[1], pixel[2]);
        if a == 255 {
            pixel[0] = b;
            pixel[1] = g;
            pixel[2] = r;
        } else {
            let inv = 255. / f32::from(a);
            pixel[0] = (f32::from(b) * inv).round().min(255.) as u8;
            pixel[1] = (f32::from(g) * inv).round().min(255.) as u8;
            pixel[2] = (f32::from(r) * inv).round().min(255.) as u8;
        }
    }
    let buffer = RgbaImage::from_raw(width, height, data)?;
    Some(Frame::new(buffer))
}

fn paint_of(color: Hsla) -> Paint<'static> {
    let rgba = Rgba::from(color);
    let mut paint = Paint {
        anti_alias: true,
        blend_mode: BlendMode::SourceOver,
        ..Paint::default()
    };
    paint.set_color(
        Color::from_rgba(rgba.r, rgba.g, rgba.b, rgba.a.clamp(0., 1.))
            .unwrap_or(Color::TRANSPARENT),
    );
    paint
}

fn draw_all(
    series: &[&Series],
    geometry: Geometry,
    style: ChartStyle,
    dots: bool,
    transform: Transform,
    pixmap: &mut Pixmap,
) {
    if style == ChartStyle::Dense {
        draw_rows(series, geometry, transform, pixmap);
    }
    let bars: Vec<&Series> = series
        .iter()
        .copied()
        .filter(|line| line.look(style) == Look::Bars)
        .collect();
    draw_bars(&bars, geometry, transform, pixmap);
    for &line in series {
        match line.look(style) {
            Look::Line { filled } => {
                let runs = geometry.runs(&line.samples);
                for run in &runs {
                    draw_line(line, filled, run, geometry.plot.bottom(), transform, pixmap);
                }
                if dots {
                    draw_dots(line, &runs, transform, pixmap);
                }
            }
            Look::Steps { filled } => {
                for run in geometry.runs(&line.samples) {
                    let stepped = levels(&run, geometry.step());
                    draw_line(
                        line,
                        filled,
                        &stepped,
                        geometry.plot.bottom(),
                        transform,
                        pixmap,
                    );
                }
            }
            Look::Bars | Look::Row => {}
        }
    }
}

fn draw_line(
    series: &Series,
    filled: bool,
    run: &[gpui::Point<Pixels>],
    bottom: Pixels,
    transform: Transform,
    pixmap: &mut Pixmap,
) {
    let [first, rest @ ..] = run else { return };
    let Some(last) = rest.last() else { return };
    let bottom = f32::from(bottom);
    if filled {
        let mut pb = PathBuilder::new();
        pb.move_to(f32::from(first.x), bottom);
        for &pt in run {
            pb.line_to(f32::from(pt.x), f32::from(pt.y));
        }
        pb.line_to(f32::from(last.x), bottom);
        pb.close();
        if let Some(path) = pb.finish() {
            let paint = paint_of(alpha(series.color, 0.16));
            pixmap.fill_path(&path, &paint, FillRule::Winding, transform, None);
        }
    }
    let mut pb = PathBuilder::new();
    pb.move_to(f32::from(first.x), f32::from(first.y));
    for &pt in rest {
        pb.line_to(f32::from(pt.x), f32::from(pt.y));
    }
    if let Some(path) = pb.finish() {
        let paint = paint_of(series.line_color());
        let stroke = Stroke {
            width: f32::from(series.width),
            line_cap: LineCap::Butt,
            line_join: LineJoin::Bevel,
            ..Stroke::default()
        };
        pixmap.stroke_path(&path, &paint, &stroke, transform, None);
    }
}

fn draw_dots(
    series: &Series,
    runs: &[Vec<gpui::Point<Pixels>>],
    transform: Transform,
    pixmap: &mut Pixmap,
) {
    let radius = f32::from(series.dot_radius);
    let mut pb = PathBuilder::new();
    for &center in runs.iter().flatten() {
        pb.push_circle(f32::from(center.x), f32::from(center.y), radius);
    }
    if let Some(path) = pb.finish() {
        let paint = paint_of(series.line_color());
        pixmap.fill_path(&path, &paint, FillRule::Winding, transform, None);
    }
}

fn draw_bars(series: &[&Series], geometry: Geometry, transform: Transform, pixmap: &mut Pixmap) {
    const MIN_HEIGHT: Pixels = px(1.5);
    const MIN_WIDTH: Pixels = px(2.);

    if series.is_empty() {
        return;
    }
    let step = geometry.step();
    let group = if step < px(3.) { step } else { step * 0.82 };
    let is_beside = group / series.len() as f32 >= MIN_WIDTH;
    let width = if is_beside {
        group / series.len() as f32
    } else {
        group
    };
    let value = |line: usize, age: usize| -> Option<f32> {
        let samples = &series[line].samples;
        samples[samples.len().checked_sub(age + 1)?]
    };
    let rank = |line: usize, age: usize, value_here: f32| {
        let others = (0..series.len()).filter(|other| *other != line);
        let higher = others.filter(|other| {
            value(*other, age)
                .is_some_and(|it| it > value_here || it == value_here && *other < line)
        });
        higher.count()
    };
    let passes = if is_beside { 1 } else { series.len() };
    for pass in 0..passes {
        for (line, &series_here) in series.iter().enumerate() {
            let mut pb = PathBuilder::new();
            for age in 0..series_here.samples.len() {
                let Some(value_here) = value(line, age) else {
                    continue;
                };
                if !is_beside && rank(line, age, value_here) != pass {
                    continue;
                }
                let left = geometry.x(age) - group / 2.;
                let left = if is_beside {
                    left + width * line as f32
                } else {
                    left
                };
                let bottom = geometry.plot.bottom();
                let top = geometry.y(value_here).min(bottom - MIN_HEIGHT);
                let gap = if is_beside && series.len() > 1 {
                    px(0.5)
                } else {
                    px(0.)
                };
                let bar = Bounds::new(point(left, top), size(width - gap, bottom - top));
                push_rounded_top_bar(&mut pb, bar);
            }
            if let Some(path) = pb.finish() {
                let paint = paint_of(series_here.color);
                pixmap.fill_path(&path, &paint, FillRule::Winding, transform, None);
            }
        }
    }
}

fn push_rounded_top_bar(pb: &mut PathBuilder, bar: Bounds<Pixels>) {
    let left = f32::from(bar.left());
    let right = f32::from(bar.right());
    let top = f32::from(bar.top());
    let bottom = f32::from(bar.bottom());
    if right <= left || bottom <= top {
        return;
    }
    let radius = ((right - left) / 2.).min(bottom - top).min(3.);
    pb.move_to(left, bottom);
    if radius > 0.75 {
        // Kappa for a 90° quarter circle: 4/3 * (sqrt(2) - 1).
        const K: f32 = 0.552_284_8;
        let c = radius * K;
        pb.line_to(left, top + radius);
        pb.cubic_to(
            left,
            top + radius - c,
            left + radius - c,
            top,
            left + radius,
            top,
        );
        pb.line_to(right - radius, top);
        pb.cubic_to(
            right - radius + c,
            top,
            right,
            top + radius - c,
            right,
            top + radius,
        );
    } else {
        pb.line_to(left, top);
        pb.line_to(right, top);
    }
    pb.line_to(right, bottom);
    pb.close();
}

fn draw_rows(series: &[&Series], geometry: Geometry, transform: Transform, pixmap: &mut Pixmap) {
    const STRENGTHS: usize = 12;
    const FAINTEST: f32 = 0.08;

    if series.is_empty() {
        return;
    }
    let height = geometry.plot.size.height / series.len() as f32;
    let row_gap = if series.len() == 1 {
        px(0.)
    } else {
        (height * 0.16).min(px(4.))
    };
    for (row, &series_here) in series.iter().enumerate() {
        let step = geometry.step();
        let gap = if step < px(3.) { px(0.) } else { px(1.) };
        let top = geometry.plot.top() + height * row as f32;
        let bottom = top + height - row_gap;
        let newest = series_here.samples.len().saturating_sub(1);
        for (index, sample) in series_here.samples.iter().enumerate() {
            let Some(value) = sample else { continue };
            let strength = ((value / 100.).clamp(0., 1.) * (STRENGTHS - 1) as f32).round();
            let share = strength / (STRENGTHS - 1) as f32;
            let opacity = FAINTEST + (1. - FAINTEST) * share;
            let left = geometry.x(newest - index) - (step - gap) / 2.;
            let right = left + step - gap;
            if let Some(rect) = Rect::from_ltrb(
                f32::from(left),
                f32::from(top),
                f32::from(right),
                f32::from(bottom),
            ) {
                let paint = paint_of(alpha(series_here.color, opacity));
                pixmap.fill_rect(rect, &paint, transform, None);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use gpui::rgb;

    use super::*;
    use crate::ChartClass;

    #[test]
    fn subpixel_phase_snapping_handles_positive_and_negative_offsets() {
        for (dev_x, expected) in [
            (10.0, (10, 0)),
            (9.5, (9, 1)),
            (9.0, (9, 0)),
            (0.4, (0, 1)),
            (0.1, (0, 0)),
            (-0.5, (-1, 1)),
            (-1.0, (-1, 0)),
            (-1.5, (-2, 1)),
        ] {
            assert_eq!(snap_phase(dev_x, 2), expected, "dev_x={dev_x}");
        }
        for (dev_x, expected) in [
            (10.0, (10, 0)),
            (9.75, (9, 3)),
            (9.5, (9, 2)),
            (9.25, (9, 1)),
            (9.0, (9, 0)),
            (-0.25, (-1, 3)),
            (-0.5, (-1, 2)),
            (-0.75, (-1, 1)),
            (-1.0, (-1, 0)),
        ] {
            assert_eq!(snap_phase(dev_x, 4), expected, "4-phase dev_x={dev_x}");
        }
        assert_eq!(snap_phase(9.6, 1), (10, 0));
        assert_eq!(snap_phase(-0.6, 1), (-1, 0));
    }

    #[test]
    fn a_strip_is_drawn_again_only_once_it_is_elsewhere() {
        let plot = Bounds::new(point(px(13.3), px(0.)), size(px(570.), px(100.)));
        let (steps, max_pending, speed) = (57., 2., 1. / 1.1);
        for (phases, scale) in [(4, 1.), (2, 2.), (1, 3.)] {
            let drawn = |pending: f32| {
                let left = plot.left() - room_at_left(plot, steps, max_pending, true);
                let left = left + plot.size.width / steps * pending;
                snap_phase(f32::from(left) * scale, phases)
            };
            let mut pending = 1.;
            let mut frames = 0;
            while pending > 0.02 {
                let wait = until_moved(plot, steps, pending, max_pending, speed, phases, scale);
                let wait = wait.as_secs_f32();
                let just_before = pending - (wait - 0.0005).max(0.) * speed;
                assert_eq!(drawn(just_before), drawn(pending), "too late at {pending}");
                let after = pending - (wait + 0.0005) * speed;
                assert_ne!(drawn(after), drawn(pending), "too early at {pending}");
                pending = after;
                frames += 1;
            }
            // As many as there are places to be drawn at, whatever the refresh rate.
            let places = (10. * scale * f32::from(phases)) as i32;
            assert!(
                (places - 3..=places + 1).contains(&frames),
                "{frames} of {places}"
            );
        }
    }

    #[test]
    fn strip_key_matches_identical_reallocated_samples() {
        let color: Hsla = rgb(0x3f8f86).into();
        let a = Series::area([Some(10.), None, Some(40.)].into(), color);
        let b = Series::area([Some(10.), None, Some(40.)].into(), color);
        let c = Series::area([Some(10.), None, Some(41.)].into(), color);
        assert_eq!(SeriesKey::of(&a), SeriesKey::of(&b));
        assert_ne!(SeriesKey::of(&a), SeriesKey::of(&c));
    }

    #[test]
    fn every_chart_style_rasterizes_into_visible_pixels() {
        let color: Hsla = rgb(0xff4422).into();
        let samples: Arc<[Option<f32>]> = (0..60)
            .map(|i| (i != 30).then_some((i * 100 / 59) as f32))
            .collect();
        let main = Series::area(samples.clone(), color);
        let beside = Series::line(samples, rgb(0x2288ff).into()).beside();
        let all = [&main, &beside];
        let plot = Bounds::new(point(px(24.), MARGIN), size(px(300.), px(120.)));

        for style in ChartClass::Values
            .styles()
            .iter()
            .chain(&[ChartStyle::Stacked])
        {
            let fills_slots = matches!(
                style,
                ChartStyle::Bars | ChartStyle::Stacked | ChartStyle::Steps | ChartStyle::Dense
            );
            let geometry = Geometry {
                plot,
                steps: 57.,
                pending: 0.,
                fills_slots,
            };
            let image =
                rasterize_strip(&all, geometry, *style, true, 1., 2, 360, 126).expect("image");
            assert_eq!(image.frame_count(), 2, "{style:?}");
            for frame in 0..2 {
                let bytes = image.as_bytes(frame).expect("frame bytes");
                let painted = bytes.as_chunks::<4>().0.iter().any(|px| px[3] > 0);
                assert!(painted, "{style:?} frame {frame} had no painted pixels");
            }
        }
    }
}
