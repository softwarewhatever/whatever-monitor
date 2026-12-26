use gpui::{
    AnyElement, App, IntoElement, ParentElement, Pixels, RenderOnce, Window, div, prelude::*, px,
};
use gpui_m3::{Card, Theme};

/// Tonal elevation: higher surfaces are lighter in the dark theme, with no shadows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SurfaceLevel {
    Lowest,
    Low,
    #[default]
    Default,
    High,
    Highest,
}

/// A card that fills the space its parent gives it.
#[derive(IntoElement, Default)]
pub struct SurfaceCard {
    level: SurfaceLevel,
    children: Vec<AnyElement>,
}

impl SurfaceCard {
    pub const PADDING: Pixels = px(24.);
    pub const GAP: Pixels = px(16.);

    pub fn new(level: SurfaceLevel) -> Self {
        Self {
            level,
            children: Vec::new(),
        }
    }
}

impl ParentElement for SurfaceCard {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl RenderOnce for SurfaceCard {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let scheme = Theme::of(cx);
        let background = match self.level {
            SurfaceLevel::Lowest => scheme.surface_container_lowest,
            SurfaceLevel::Low => scheme.surface_container_low,
            SurfaceLevel::Default => scheme.surface_container,
            SurfaceLevel::High => scheme.surface_container_high,
            SurfaceLevel::Highest => scheme.surface_container_highest,
        };
        // `Card` sizes to its content; a one-cell grid stretches it both ways.
        div().size_full().grid().grid_cols(1).grid_rows(1).child(
            Card::plain()
                .bg(background)
                .padding(Self::PADDING)
                .gap(Self::GAP)
                .children(self.children),
        )
    }
}
