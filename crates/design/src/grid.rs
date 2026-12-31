use std::rc::Rc;

use gpui::{
    App, Bounds, Hsla, Pixels, ShapedLine, SharedString, TextAlign, Window, fill, point, px, size,
};
use gpui_m3::theme::alpha;

use crate::sparkline;

/// Lines behind a [`Sparkline`](crate::Sparkline) at round percentages and moments, with labels.
///
/// It stands still while the chart slides, as each line marks an age and not a sample.
#[derive(Clone)]
pub struct Grid {
    color: Hsla,
    every: usize,
    /// Without it, there are only lines.
    age_label: Option<Rc<dyn Fn(usize) -> SharedString>>,
    value_label: Rc<dyn Fn(usize) -> SharedString>,
    /// Those of the axis at the right, if there is one.
    right_label: Option<Rc<dyn Fn(usize) -> SharedString>>,
}

impl Grid {
    const FONT_SIZE: Pixels = px(11.);
    const LINE_HEIGHT: Pixels = px(16.);
    /// Between the labels and the chart.
    const GAP: Pixels = px(8.);
    /// Labels closer than this are hard to tell apart.
    const MIN_SPACING: Pixels = px(20.);
    const LINE_OPACITY: f32 = 0.16;

    /// The height it takes from the chart.
    pub const HEIGHT: Pixels = px(28.);

    /// `color` is for the labels; the lines are a fainter shade of it. There is a vertical line
    /// `every` so many samples, labeled by `age_label` with how many samples ago that is.
    pub fn new(
        color: Hsla,
        every: usize,
        age_label: impl Fn(usize) -> SharedString + 'static,
    ) -> Self {
        Self {
            color,
            every: every.max(1),
            age_label: Some(Rc::new(age_label)),
            value_label: Rc::new(percent_label),
            right_label: None,
        }
    }

    /// What to call the values, which go from 0 to 100, if they are not percentages.
    pub fn values(mut self, label: impl Fn(usize) -> SharedString + 'static) -> Self {
        self.value_label = Rc::new(label);
        self
    }

    /// A second axis, at the right, for what is [beside](crate::Series::beside) the main lines.
    pub fn right_values(mut self, label: impl Fn(usize) -> SharedString + 'static) -> Self {
        self.right_label = Some(Rc::new(label));
        self
    }

    /// Only the lines, for a chart too small for labels.
    pub fn unlabeled(color: Hsla, every: usize) -> Self {
        Self {
            color,
            every: every.max(1),
            age_label: None,
            value_label: Rc::new(percent_label),
            right_label: None,
        }
    }

    /// Paints the grid and returns the part of `area` left for the chart, which shows `steps`
    /// samples side by side. Without `has_values`, the height of the chart means nothing.
    pub(crate) fn paint(
        &self,
        area: Bounds<Pixels>,
        steps: f32,
        has_values: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> Bounds<Pixels> {
        // Shape each 25% Y-axis label once for both gutter sizing and painting.
        let shape_axis = |label: &Rc<dyn Fn(usize) -> SharedString>| -> Vec<ShapedLine> {
            (0..=100)
                .step_by(25)
                .map(|value| self.shape(label(value), window))
                .collect()
        };
        let (left_labels, right_labels) = if self.age_label.is_some() && has_values {
            (
                shape_axis(&self.value_label),
                self.right_label.as_ref().map(shape_axis),
            )
        } else {
            (Vec::new(), None)
        };
        let gutter = |labels: &[ShapedLine]| {
            if labels.is_empty() {
                return px(0.);
            }
            labels
                .iter()
                .map(ShapedLine::width)
                .fold(px(0.), Pixels::max)
                + Self::GAP
        };
        let plot = if self.age_label.is_some() {
            // The same whatever the height, so that charts of one width line up.
            let left = gutter(&left_labels);
            let right = right_labels.as_deref().map_or(px(0.), gutter);
            Bounds::from_corners(
                // The top label is centered on its line.
                point(area.left() + left, area.top() + Self::LINE_HEIGHT / 2.),
                point(
                    area.right() - right,
                    area.bottom() - (Self::HEIGHT - Self::LINE_HEIGHT / 2.),
                ),
            )
        } else {
            sparkline::plot(area)
        };
        let line_color = alpha(self.color, Self::LINE_OPACITY);
        let thickness = px(1.);

        let percents = (0..=100).step_by(percent_step(plot.size.height));
        for percent in percents.filter(|_| has_values) {
            let y = plot.bottom() - plot.size.height * (percent as f32 / 100.);
            let start = point(plot.left(), y - thickness / 2.);
            let line = Bounds::new(start, size(plot.size.width, thickness));
            window.paint_quad(fill(line, line_color));

            if let Some(label) = left_labels.get(percent / 25) {
                let x = plot.left() - Self::GAP - label.width();
                let top = y - Self::LINE_HEIGHT / 2.;
                paint_label(label, x, top, window, cx);
                if let Some(label) = right_labels
                    .as_ref()
                    .and_then(|labels| labels.get(percent / 25))
                {
                    paint_label(label, plot.right() + Self::GAP, top, window, cx);
                }
            }
        }

        for age in (0..=steps as usize).step_by(self.every) {
            let x = plot.right() - plot.size.width * (age as f32 / steps);
            let start = point(
                (x - thickness / 2.).min(plot.right() - thickness),
                plot.top(),
            );
            let line = Bounds::new(start, size(thickness, plot.size.height));
            window.paint_quad(fill(line, line_color));

            if let Some(age_label) = &self.age_label {
                let label = self.shape(age_label(age), window);
                let x = (x - label.width() / 2.).min(area.right() - label.width());
                paint_label(&label, x, area.bottom() - Self::LINE_HEIGHT, window, cx);
            }
        }
        plot
    }

    fn shape(&self, text: SharedString, window: &Window) -> ShapedLine {
        let mut run = window.text_style().to_run(text.len());
        run.color = self.color;
        window
            .text_system()
            .shape_line(text, Self::FONT_SIZE, &[run], None)
    }
}

fn percent_label(value: usize) -> SharedString {
    format!("{value}%").into()
}

fn paint_label(label: &ShapedLine, x: Pixels, y: Pixels, window: &mut Window, cx: &mut App) {
    let origin = point(x, y);
    // Fails only if a glyph cannot be rasterized; the chart is still worth showing.
    let _ = label.paint(origin, Grid::LINE_HEIGHT, TextAlign::Left, None, window, cx);
}

/// The smallest round step whose labels have room in a chart this tall.
fn percent_step(height: Pixels) -> usize {
    [25, 50]
        .into_iter()
        .find(|step| height * (*step as f32 / 100.) >= Grid::MIN_SPACING)
        .unwrap_or(100)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_charts_have_fewer_percentages() {
        assert_eq!(percent_step(px(300.)), 25);
        assert_eq!(percent_step(px(80.)), 25);
        assert_eq!(percent_step(px(79.)), 50);
        assert_eq!(percent_step(px(40.)), 50);
        assert_eq!(percent_step(px(39.)), 100);
        assert_eq!(percent_step(px(0.)), 100);
    }
}
