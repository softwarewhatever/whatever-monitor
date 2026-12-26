use std::{f32::consts::PI, rc::Rc};

use gpui::{
    Anchor, AnyElement, App, ClickEvent, Corners, Div, ElementId, Entity, Hsla, IntoElement,
    Pixels, RenderOnce, SharedString, Stateful, Window, div, prelude::*, px,
};
use gpui_m3::{
    Elevation, Icon, Scheme, ShapeName, Spring, Theme, corner,
    interaction::{Interaction, interactive, keyboard_focus, state_layer, use_interaction},
    motion::{animate_color, animate_f32, animate_px, entrance, key, stagger},
    reveal, reveal_at,
    shapes::avatar_for,
    theme::type_scale::{self, TypeScaleExt},
};

use crate::MorphingShape;

type OnRun = Rc<dyn Fn(&mut Window, &mut App)>;

/// How serious an [`Action`] is, which decides its colors.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActionTone {
    Calm,
    Caution,
    Danger,
}

impl ActionTone {
    /// A color for something quiet and one for what is on it.
    fn soft(self, scheme: &Scheme) -> (Hsla, Hsla) {
        match self {
            Self::Calm => (scheme.secondary_container, scheme.on_secondary_container),
            Self::Caution => (scheme.tertiary_container, scheme.on_tertiary_container),
            Self::Danger => (scheme.error_container, scheme.on_error_container),
        }
    }

    /// The same for something that stands out.
    fn strong(self, scheme: &Scheme) -> (Hsla, Hsla) {
        match self {
            Self::Calm => (scheme.secondary, scheme.on_secondary),
            Self::Caution => (scheme.tertiary, scheme.on_tertiary),
            Self::Danger => (scheme.error, scheme.on_error),
        }
    }
}

/// What the shape behind an [`Action`]'s icon looks like, and what it becomes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ActionShapes {
    pub rest: ShapeName,
    pub pointed: ShapeName,
    /// After the first of two clicks.
    pub armed: ShapeName,
}

/// One line of an [`ActionMenu`].
pub struct Action {
    name: SharedString,
    label: SharedString,
    explanation: SharedString,
    icon: SharedString,
    shapes: ActionShapes,
    tone: ActionTone,
    confirms: bool,
    starts_group: bool,
    on_run: Option<OnRun>,
}

impl Action {
    /// `name` tells it from the menu's other actions, and is its debug selector.
    pub fn new(
        name: impl Into<SharedString>,
        label: impl Into<SharedString>,
        icon: impl Into<SharedString>,
        shapes: ActionShapes,
    ) -> Self {
        Self {
            name: name.into(),
            label: label.into(),
            explanation: SharedString::default(),
            icon: icon.into(),
            shapes,
            tone: ActionTone::Calm,
            confirms: false,
            starts_group: false,
            on_run: None,
        }
    }

    pub fn explanation(mut self, explanation: impl Into<SharedString>) -> Self {
        self.explanation = explanation.into();
        self
    }

    pub fn tone(mut self, tone: ActionTone) -> Self {
        self.tone = tone;
        self
    }

    /// Whether it takes a second click.
    pub fn confirms(mut self, confirms: bool) -> Self {
        self.confirms = confirms;
        self
    }

    /// Whether there is a gap above it.
    pub fn starts_group(mut self, starts_group: bool) -> Self {
        self.starts_group = starts_group;
        self
    }

    /// Without it, the action is only a note.
    pub fn on_run(mut self, on_run: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_run = Some(Rc::new(on_run));
        self
    }
}

/// The action that waits for its second click.
#[derive(Clone, PartialEq)]
struct Armed {
    name: SharedString,
    /// Then the pointer is not on it, and says nothing about whether it was left.
    by_keyboard: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Attention {
    Rest,
    Pointed,
    Armed,
}

/// What can be done to one thing, which the header names.
///
/// Every action has a shape, which changes when the pointer is on it and again when it waits for a
/// second click. The shape in the header follows, so the whole menu shows what is about to happen.
///
/// Place it with `context_menu`: it grows from its top left corner. `id` must be another one each
/// time it opens.
#[derive(IntoElement)]
pub struct ActionMenu {
    id: ElementId,
    title: SharedString,
    summary: SharedString,
    presence: f32,
    actions: Vec<Action>,
}

impl ActionMenu {
    const WIDTH: Pixels = px(288.);
    const PADDING: Pixels = px(8.);
    /// Between two actions of a group, which look like one piece cut in two.
    const SEAM: Pixels = px(2.);
    const GROUP_GAP: Pixels = px(8.);
    const EMBLEM: Pixels = px(52.);

    pub fn new(
        id: impl Into<ElementId>,
        title: impl Into<SharedString>,
        summary: impl Into<SharedString>,
    ) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            summary: summary.into(),
            presence: 1.,
            actions: Vec::new(),
        }
    }

    /// From 1 (shown) to 0 (gone), as `presence` returns it. Nothing can be run once it leaves.
    pub fn presence(mut self, presence: f32) -> Self {
        self.presence = presence;
        self
    }

    pub fn action(mut self, action: Action) -> Self {
        self.actions.push(action);
        self
    }

    /// The first letter in a shape that belongs to the name, until an action takes it over.
    fn emblem(
        &self,
        attention: Option<(&Action, Attention)>,
        window: &mut Window,
        cx: &mut App,
    ) -> impl IntoElement + use<> {
        let scheme = *Theme::of(cx);
        let (own_shape, own_tone) = avatar_for(&self.title);
        let (shape, (color, on_color), turn, grow) = match attention {
            None => (own_shape, own_tone.colors(&scheme), 0., 1.),
            Some((action, attention)) => {
                let colors = action.tone.strong(&scheme);
                match attention {
                    Attention::Armed => (action.shapes.armed, colors, PI / 2., 1.12),
                    _ => (action.shapes.pointed, colors, PI / 4., 1.),
                }
            }
        };
        let id = key(&self.id, "emblem");
        let color = animate_color(key(&id, "color"), Spring::EFFECTS, color, window, cx);
        let on_color = animate_color(key(&id, "on-color"), Spring::EFFECTS, on_color, window, cx);
        let turn = animate_f32(key(&id, "turn"), Spring::SPATIAL, turn, window, cx);
        let grow = animate_f32(key(&id, "grow"), Spring::SPATIAL_FAST, grow, window, cx);
        let entry = entrance(key(&id, "entry"), Spring::SPATIAL, 0., window, cx);
        let initial: SharedString = self
            .title
            .chars()
            .find(|c| c.is_alphanumeric())
            .map(|c| c.to_uppercase().to_string())
            .unwrap_or_default()
            .into();
        MorphingShape::new(id, shape, Self::EMBLEM, color)
            .rotate(turn - (1. - entry) * PI)
            .scale(grow * (0.4 + 0.6 * entry))
            .child(
                div()
                    .type_style(type_scale::TITLE_LARGE)
                    .text_color(on_color)
                    .child(initial),
            )
    }

    fn header(&self, emblem: AnyElement, cx: &App) -> impl IntoElement + use<> {
        let scheme = Theme::of(cx);
        div()
            .flex()
            .items_center()
            .gap_3()
            .p_2()
            .child(emblem)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .truncate()
                            .type_style(type_scale::TITLE_MEDIUM)
                            .text_color(scheme.on_surface)
                            .child(self.title.clone()),
                    )
                    .child(
                        div()
                            .truncate()
                            .type_style(type_scale::BODY_SMALL)
                            .text_color(scheme.on_surface_variant)
                            .child(self.summary.clone()),
                    ),
            )
    }
}

impl RenderOnce for ActionMenu {
    fn render(mut self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let scheme = *Theme::of(cx);
        let is_leaving = self.presence < 1.;
        let actions = std::mem::take(&mut self.actions);
        let armed = window.use_keyed_state(key(&self.id, "armed"), cx, |_, _| None::<Armed>);
        let rows: Vec<_> = actions
            .iter()
            .map(|action| {
                let id = ElementId::from((self.id.clone(), action.name.clone()));
                let state = use_interaction(&id, window, cx);
                (id, state)
            })
            .collect();
        let pointed = rows
            .iter()
            .position(|(_, state)| state.read(cx).hovered)
            .filter(|index| actions[*index].on_run.is_some());
        // Leaving it takes back the first click.
        let armed_index = armed.read(cx).as_ref().and_then(|armed| {
            let index = actions
                .iter()
                .position(|action| action.name == armed.name)?;
            let is_kept =
                is_leaving || pointed == Some(index) || (armed.by_keyboard && pointed.is_none());
            is_kept.then_some(index)
        });
        if armed_index.is_none() && armed.read(cx).is_some() {
            armed.update(cx, |armed, _| *armed = None);
        }
        let attention = |index| match (armed_index, pointed) {
            (Some(armed), _) if armed == index => Attention::Armed,
            (None, Some(pointed)) if pointed == index => Attention::Pointed,
            _ => Attention::Rest,
        };

        let emblem = self.emblem(
            armed_index
                .or(pointed)
                .map(|index| (&actions[index], attention(index))),
            window,
            cx,
        );
        let header = self.header(emblem.into_any_element(), cx);
        let count = actions.len();
        let starts: Vec<_> = (0..=count)
            .map(|index| index == 0 || index == count || actions[index].starts_group)
            .collect();
        let rows: Vec<_> = actions
            .into_iter()
            .zip(rows)
            .enumerate()
            .map(|(index, (action, (id, state)))| {
                let gap = match index {
                    0 => px(0.),
                    _ if starts[index] => Self::GROUP_GAP,
                    _ => Self::SEAM,
                };
                let row = Row {
                    id,
                    index,
                    action,
                    attention: attention(index),
                    is_first: starts[index],
                    is_last: starts[index + 1],
                    is_leaving,
                    state,
                    armed: armed.clone(),
                };
                div().mt(gap).child(row.render(window, cx))
            })
            .collect();

        let surface = div()
            .w(Self::WIDTH)
            .flex()
            .flex_col()
            .p(Self::PADDING)
            .rounded(corner::XL)
            .bg(scheme.surface_container_high)
            .shadow(Elevation::Level3.shadow(&scheme))
            .child(header)
            .child(div().mt_1().flex().flex_col().children(rows));
        if is_leaving {
            reveal_at(surface, Anchor::TopLeft, self.presence)
        } else {
            reveal(surface, &self.id, Anchor::TopLeft, window, cx)
        }
    }
}

struct Row {
    id: ElementId,
    index: usize,
    action: Action,
    attention: Attention,
    /// Of its group.
    is_first: bool,
    is_last: bool,
    is_leaving: bool,
    state: Entity<Interaction>,
    armed: Entity<Option<Armed>>,
}

impl Row {
    const HEIGHT: Pixels = px(52.);
    const SHAPE: Pixels = px(36.);
    const ICON: Pixels = px(18.);
    /// Between the first rows, in seconds.
    const STAGGER: f32 = 0.035;
    /// How far above its place each one starts, so that they unfold from the header.
    const SLIDE: Pixels = px(24.);

    fn render(self, window: &mut Window, cx: &mut App) -> Stateful<Div> {
        let Self { id, action, .. } = self;
        let scheme = *Theme::of(cx);
        let (soft, strong) = (action.tone.soft(&scheme), action.tone.strong(&scheme));
        let rest = (scheme.surface_container_highest, scheme.on_surface);
        // The more serious, the more color.
        let ((color, on_color), (shape_color, icon_color), shape, turn, grow) = match self.attention
        {
            Attention::Rest => (rest, soft, action.shapes.rest, 0., 1.),
            Attention::Pointed => (soft, strong, action.shapes.pointed, PI / 4., 1.08),
            Attention::Armed => (strong, soft, action.shapes.armed, PI / 2., 1.16),
        };
        let is_pressed = self.state.read(cx).pressed;
        let grow = if is_pressed { 0.82 } else { grow };

        let effect = Spring::EFFECTS;
        let color = animate_color(key(&id, "color"), effect, color, window, cx);
        let on_color = animate_color(key(&id, "on-color"), effect, on_color, window, cx);
        let shape_color = animate_color(key(&id, "shape-color"), effect, shape_color, window, cx);
        let icon_color = animate_color(key(&id, "icon-color"), effect, icon_color, window, cx);
        let turn = animate_f32(key(&id, "turn"), Spring::SPATIAL, turn, window, cx);
        let grow = animate_f32(key(&id, "grow"), Spring::SPATIAL_FAST, grow, window, cx);
        // It comes loose from its neighbours as a pill.
        let mut radius = |name, is_outer| {
            let radius = match self.attention {
                Attention::Rest if is_outer => corner::LI,
                Attention::Rest => corner::XS,
                _ => Self::HEIGHT / 2.,
            };
            animate_px(key(&id, name), Spring::SPATIAL_FAST, radius, window, cx).max(px(0.))
        };
        let (top, bottom) = (
            radius("top-radius", self.is_first),
            radius("bottom-radius", self.is_last),
        );
        let radii = Corners {
            top_left: top,
            top_right: top,
            bottom_right: bottom,
            bottom_left: bottom,
        };
        let delay = stagger(self.index + 1, Self::STAGGER, 6);
        let slide = entrance(key(&id, "slide"), Spring::SPATIAL, delay, window, cx);
        let fade = entrance(key(&id, "fade"), Spring::EFFECTS, delay, window, cx).clamp(0., 1.);

        let is_enabled = action.on_run.is_some();
        let layer = state_layer(&id, &self.state, radii, on_color, window, cx);
        let label = match self.attention {
            Attention::Armed => "Click again to confirm".into(),
            _ => action.label,
        };
        let row = div()
            .id(id.clone())
            .relative()
            .top(-Self::SLIDE * (1. - slide))
            .opacity(if is_enabled { fade } else { fade * 0.6 })
            .flex()
            .items_center()
            .gap_3()
            .h(Self::HEIGHT)
            .px_2()
            .rounded_t(top)
            .rounded_b(bottom)
            .bg(color)
            .text_color(on_color)
            .child(layer)
            .child(
                MorphingShape::new(key(&id, "shape"), shape, Self::SHAPE, shape_color)
                    .rotate(turn)
                    .scale(grow)
                    .child(Icon::new(action.icon).size(Self::ICON).color(icon_color)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .truncate()
                            .type_style(type_scale::LABEL_LARGE)
                            .child(label),
                    )
                    .child(
                        div()
                            .truncate()
                            .type_style(type_scale::BODY_SMALL)
                            .opacity(0.8)
                            .child(action.explanation),
                    ),
            );
        let Some(on_run) = action.on_run.filter(|_| !self.is_leaving) else {
            return row;
        };
        let (name, armed, confirms) = (action.name.clone(), self.armed, action.confirms);
        let row = interactive(row, &self.state, true, true);
        keyboard_focus(row, &id, radii, false, window, cx)
            .debug_selector(|| action.name.to_string())
            .on_click(move |event, window, cx| {
                let is_armed = armed.read(cx).as_ref().is_some_and(|it| it.name == name);
                if is_armed {
                    on_run(window, cx);
                } else if event.click_count() > 1 {
                    // The rest of a double click on what opened the menu, which may have come up
                    // right under the pointer.
                } else if confirms {
                    let by_keyboard = matches!(event, ClickEvent::Keyboard(_));
                    let name = name.clone();
                    armed.update(cx, |armed, cx| {
                        *armed = Some(Armed { name, by_keyboard });
                        cx.notify();
                    });
                } else {
                    on_run(window, cx);
                }
            })
    }
}
