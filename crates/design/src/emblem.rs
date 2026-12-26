use std::f32::consts::PI;

use gpui::{App, ElementId, Hsla, IntoElement, Pixels, RenderOnce, SharedString, Window, px};
use gpui_m3::{
    Icon, Scheme, ShapeName, Spring, Theme,
    motion::{animate_color, animate_f32, entrance, key},
};

use crate::{MorphingShape, glide::is_smooth, progress_bar::DANGER_FROM};

/// What an [`Emblem`] says about the thing it stands for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EmblemState {
    /// Nothing is known, which is not the same as calm.
    Unknown,
    Calm,
    /// Worth a look.
    Raised,
    Critical,
}

impl EmblemState {
    const RAISED_FROM: f32 = 0.6;

    /// For something without a load.
    pub fn of_known(is_known: bool) -> Self {
        if is_known { Self::Calm } else { Self::Unknown }
    }

    /// For a load in percent, if it was measured. Critical just when a `ProgressBar` turns red.
    pub fn of_load(percent: Option<f32>) -> Self {
        match percent.map(|percent| percent / 100.) {
            None => Self::Unknown,
            Some(load) if load >= DANGER_FROM => Self::Critical,
            Some(load) if load >= Self::RAISED_FROM => Self::Raised,
            Some(_) => Self::Calm,
        }
    }

    /// A color and one for what is on it.
    pub(crate) fn colors(self, scheme: &Scheme) -> (Hsla, Hsla) {
        match self {
            Self::Unknown => (scheme.surface_container_highest, scheme.on_surface_variant),
            Self::Calm => (scheme.primary_container, scheme.on_primary_container),
            Self::Raised => (scheme.primary, scheme.on_primary),
            Self::Critical => (scheme.error, scheme.on_error),
        }
    }
}

/// An icon in the shape that belongs to what it stands for. The shape gets sharper as the state
/// gets worse, like those of an `ActionMenu`, and springs in when it appears.
#[derive(IntoElement)]
pub struct Emblem {
    id: ElementId,
    icon: SharedString,
    shape: ShapeName,
    state: EmblemState,
    size: Pixels,
    is_measured: bool,
    colors: Option<(Hsla, Hsla)>,
}

impl Emblem {
    pub const SIZE: Pixels = px(48.);

    pub fn new(id: impl Into<ElementId>, icon: impl Into<SharedString>, shape: ShapeName) -> Self {
        Self {
            id: id.into(),
            icon: icon.into(),
            shape,
            state: EmblemState::Calm,
            size: Self::SIZE,
            is_measured: false,
            colors: None,
        }
    }

    /// Follows something that was measured. It then jumps between moments of the past, as every
    /// other value does.
    pub fn measured(mut self, state: EmblemState) -> Self {
        self.state = state;
        self.is_measured = true;
        self
    }

    pub fn size(mut self, size: Pixels) -> Self {
        self.size = size;
        self
    }

    /// Its color and the one for its icon, instead of those of its state. For a background on which
    /// those would not stand out.
    pub fn colors(mut self, color: Hsla, on_color: Hsla) -> Self {
        self.colors = Some((color, on_color));
        self
    }
}

impl RenderOnce for Emblem {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let is_still = self.is_measured && !is_smooth(cx);
        let (color, on_color) = self
            .colors
            .unwrap_or_else(|| self.state.colors(Theme::of(cx)));
        let (shape, turn) = match self.state {
            EmblemState::Unknown | EmblemState::Calm => (self.shape, 0.),
            EmblemState::Raised => (ShapeName::Sunny, PI / 4.),
            EmblemState::Critical => (ShapeName::Burst, PI / 2.),
        };
        let id = self.id;
        let (color, on_color, turn) = if is_still {
            (color, on_color, turn)
        } else {
            let effect = Spring::EFFECTS;
            (
                animate_color(key(&id, "color"), effect, color, window, cx),
                animate_color(key(&id, "on-color"), effect, on_color, window, cx),
                animate_f32(key(&id, "turn"), Spring::SPATIAL, turn, window, cx),
            )
        };
        let entry = entrance(key(&id, "entry"), Spring::SPATIAL, 0., window, cx);
        MorphingShape::new(id, shape, self.size, color)
            .still(is_still)
            .rotate(turn - (1. - entry) * PI)
            .scale(0.4 + 0.6 * entry)
            .child(Icon::new(self.icon).size(self.size / 2.).color(on_color))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_state_follows_the_load() {
        use EmblemState::*;
        for (load, state) in [
            (None, Unknown),
            (Some(0.), Calm),
            (Some(59.9), Calm),
            (Some(60.), Raised),
            (Some(90.), Critical),
            (Some(100.), Critical),
        ] {
            assert_eq!(EmblemState::of_load(load), state, "{load:?}");
        }
    }
}
