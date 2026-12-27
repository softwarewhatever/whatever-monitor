//! The menu to act on what a list shows, such as processes, apps or containers.

use std::{sync::Arc, time::Duration};

use gpui::{
    App, Context, Div, ElementId, Entity, FocusHandle, IntoElement, KeyDownEvent, MouseButton,
    Pixels, Point, Render, SharedString, Stateful, Subscription, Task, Window, div, prelude::*,
};
use monitor_core::{FailureCause, Recordable};
use monitor_design::{
    Action, ActionMenu, ActionShapes, ActionTone, PAUSE_ICON, PLAY_ICON, ShapeName, Toast,
    context_menu, font_family, presence,
};
use monitor_linux::{ControlFailure, ProcessAction};

use super::page::pointed_row;
use crate::{
    config::AppConfig,
    hub::{Hub, TopicSubscription},
    time_machine::TimeMachine,
};

/// One line of a list that a [`ControlMenu`] can act on.
pub trait Controlled: Clone + 'static {
    /// The snapshot that has the list.
    type List: Recordable;
    /// Tells it from the others, also in later snapshots.
    type Key: Clone + PartialEq;
    /// Such as "process".
    const KIND: &'static str;
    /// What the menu says when there are no commands, and why.
    const ENDED: (&'static str, &'static str) =
        ("Has already ended", "Its parent has not noticed yet");

    /// Whether the user wants to be able to act on it.
    fn is_enabled(config: &AppConfig) -> bool;

    fn all(list: &Self::List) -> &[Self];

    /// `None` for one of the past, which cannot be acted on.
    fn key(&self) -> Option<Self::Key>;

    /// The same for as long as it is listed.
    fn element_id(&self) -> ElementId;

    fn name(&self) -> SharedString;

    /// What the menu says under the name.
    fn summary(&self) -> SharedString;

    /// Empty if nothing can be done to it anymore, as [`Controlled::ENDED`] says.
    fn commands(&self, list: &Self::List) -> Vec<Command>;
}

type Work = Arc<dyn Fn() -> Result<(), ControlFailure> + Send + Sync>;

/// One line of the menu.
#[derive(Clone)]
pub struct Command {
    pub look: Look,
    /// What it does, such as "end", to say that it failed.
    pub verb: &'static str,
    /// What it may do that to several of, such as "processes".
    pub parts: &'static str,
    pub label: SharedString,
    pub explanation: &'static str,
    /// Whether it takes a second click.
    pub confirms: bool,
    /// Whether there is a gap above it.
    pub starts_group: bool,
    /// Runs on another thread.
    pub work: Work,
}

/// The icon, the color and the shapes of a [`Command`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Look {
    Play,
    Pause,
    End,
    Stop,
    Kill,
}

impl From<ProcessAction> for Look {
    fn from(action: ProcessAction) -> Self {
        match action {
            ProcessAction::End => Self::End,
            ProcessAction::Kill => Self::Kill,
            ProcessAction::Pause => Self::Pause,
            ProcessAction::Resume => Self::Play,
        }
    }
}

/// What can be done to a `T`, on a menu where it was clicked. Also says what went wrong.
///
/// It must be a child of the page's root, which must be `relative`.
pub struct ControlMenu<T: Controlled> {
    list: TopicSubscription<T::List>,
    /// Also while the menu leaves.
    target: Option<Target<T>>,
    is_open: bool,
    openings: usize,
    /// The button that is going down now closed the menu.
    is_closing: bool,
    problem: Option<Problem>,
    problems: usize,
    focus: FocusHandle,
    _time_machine: Subscription,
}

struct Target<T: Controlled> {
    /// Different for each time that the menu opens, so that each time it appears anew.
    opening: usize,
    key: T::Key,
    /// Where it was clicked in the window.
    position: Point<Pixels>,
}

struct Problem {
    /// Different for each, so that each one appears anew.
    id: usize,
    message: SharedString,
    _expiry: Task<()>,
}

/// Lets a list open `menu`. A click that only closes the menu must not open it again.
pub fn menu_area<T: Controlled>(list: Div, menu: Entity<ControlMenu<T>>) -> Div {
    list.capture_any_mouse_down(move |_, _, cx| {
        menu.update(cx, |menu, _| menu.is_closing = menu.is_open);
    })
}

/// Opens `menu` on a click with either button, and looks like it can be clicked.
pub fn with_menu<T: Controlled>(
    row: Div,
    target: &T,
    menu: &Entity<ControlMenu<T>>,
    cx: &App,
) -> Stateful<Div> {
    opens_menu(row, target, menu).hover(|row| pointed_row(row, cx))
}

/// The same, for a row with a look of its own under the pointer.
pub fn opens_menu<T: Controlled>(
    row: Div,
    target: &T,
    menu: &Entity<ControlMenu<T>>,
) -> Stateful<Div> {
    let (clicked, clicked_menu) = (target.clone(), menu.clone());
    let (pressed, pressed_menu) = (target.clone(), menu.clone());
    // By what it is and not by its place: if the order changes while the button is down, it must
    // not click another one.
    row.id(target.element_id())
        .cursor_pointer()
        .on_click(move |event, window, cx| {
            clicked_menu.update(cx, |menu, cx| {
                if !std::mem::take(&mut menu.is_closing) {
                    menu.show(&clicked, event.position(), window, cx);
                }
            });
        })
        .on_mouse_down(MouseButton::Right, move |event, window, cx| {
            pressed_menu.update(cx, |menu, cx| {
                menu.show(&pressed, event.position, window, cx);
            });
        })
}

impl<T: Controlled> ControlMenu<T> {
    const PROBLEM_DURATION: Duration = Duration::from_secs(6);

    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            list: cx.global::<Hub>().clone().subscribe(cx),
            target: None,
            is_open: false,
            openings: 0,
            is_closing: false,
            problem: None,
            problems: 0,
            focus: cx.focus_handle(),
            _time_machine: cx.observe(&TimeMachine::global(cx), |this, _, cx| {
                if this.is_open && !Self::is_allowed(cx) {
                    this.close(cx);
                }
            }),
        }
    }

    /// In the past, the PID may belong to another process by now.
    fn is_allowed(cx: &App) -> bool {
        T::is_enabled(cx.global())
            && !cx.global::<Hub>().is_read_only()
            && TimeMachine::global(cx).read(cx).moment().is_none()
    }

    fn show(
        &mut self,
        target: &T,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(key) = target.key().filter(|_| Self::is_allowed(cx)) else {
            return;
        };
        self.openings += 1;
        self.target = Some(Target {
            opening: self.openings,
            key,
            position,
        });
        self.is_open = true;
        // For the Escape key.
        self.focus.focus(window, cx);
        cx.notify();
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        self.is_open = false;
        cx.notify();
    }

    fn run(&mut self, command: &Command, name: SharedString, cx: &mut Context<Self>) {
        self.close(cx);
        if !Self::is_allowed(cx) {
            return;
        }
        let Command {
            verb, parts, work, ..
        } = command.clone();
        let work = cx.background_spawn(async move { work() });
        cx.spawn(async move |this, cx| {
            if let Err(failure) = work.await {
                // Fails only if the page was closed meanwhile.
                let _ = this.update(cx, |this, cx| {
                    this.report(describe(&failure, verb, parts, &name), cx);
                });
            }
        })
        .detach();
    }

    fn report(&mut self, message: SharedString, cx: &mut Context<Self>) {
        self.problems += 1;
        self.problem = Some(Problem {
            id: self.problems,
            message,
            _expiry: cx.spawn(async move |this, cx| {
                cx.background_executor().timer(Self::PROBLEM_DURATION).await;
                // Fails only if the page was closed meanwhile.
                let _ = this.update(cx, |this, cx| {
                    this.problem = None;
                    cx.notify();
                });
            }),
        });
        cx.notify();
    }

    fn menu(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<T>> {
        let is_open = self.is_open;
        let shown = self.target.as_ref().filter(|_| Self::is_allowed(cx))?;
        let id = ("control-menu", shown.opening);
        let Some(presence) = presence(id, is_open, window, cx) else {
            self.target = None;
            return None;
        };
        let list = self.list.latest(cx)?;
        // Gone once the target is.
        let target = T::all(&list)
            .iter()
            .find(|target| target.key().as_ref() == Some(&shown.key))?;

        let menu = ActionMenu::new((T::KIND, shown.opening), target.name(), target.summary())
            .presence(if is_open { 1. } else { presence.min(0.999) });
        let commands = target.commands(&list);
        let menu = if commands.is_empty() {
            menu.action(Action::new("ended", T::ENDED.0, "check", ENDED).explanation(T::ENDED.1))
        } else {
            commands.into_iter().fold(menu, |menu, command| {
                let (this, name) = (cx.entity(), target.name());
                menu.action(action(T::KIND, &command).on_run(move |_, cx| {
                    this.update(cx, |this, cx| this.run(&command, name.clone(), cx));
                }))
            })
        };
        let content = div().font_family(font_family()).child(menu);
        // What leaves must not get in the way.
        let content = if is_open {
            content
                .track_focus(&self.focus)
                .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                    if event.keystroke.key == "escape" {
                        this.close(cx);
                    }
                }))
                .occlude()
                .on_mouse_down_out(cx.listener(|this, _, _, cx| this.close(cx)))
        } else {
            content
        };
        Some(context_menu(shown.position, content))
    }
}

impl<T: Controlled> Render for ControlMenu<T> {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let problem = self.problem.as_ref().map(|problem| {
            div()
                .debug_selector(|| format!("{}-problem", T::KIND))
                .absolute()
                .bottom_2()
                .left_0()
                .right_0()
                .flex()
                .justify_center()
                .child(
                    Toast::new(("problem", problem.id), problem.message.clone()).into_any_element(),
                )
        });
        // Without an area of its own, it does not get in the way of the list.
        div()
            .absolute()
            .bottom_0()
            .left_0()
            .right_0()
            .children(problem)
            .children(self.menu(window, cx))
    }
}

const ENDED: ActionShapes = ActionShapes {
    rest: ShapeName::Circle,
    pointed: ShapeName::Circle,
    armed: ShapeName::Circle,
};

/// The shapes get sharper the more harm it does.
fn action(kind: &str, command: &Command) -> Action {
    use ShapeName::*;
    let (icon, tone, rest, pointed, armed) = match command.look {
        Look::Play => (PLAY_ICON, ActionTone::Calm, Circle, Sunny, Sunny),
        Look::Pause => (PAUSE_ICON, ActionTone::Calm, Square, Cookie4, Clover4),
        Look::End => ("x", ActionTone::Caution, Cookie6, Cookie9, Cookie12),
        Look::Stop => ("stop", ActionTone::Caution, Cookie6, Cookie9, Cookie12),
        Look::Kill => ("bolt", ActionTone::Danger, SoftBurst, Burst, Boom),
    };
    let shapes = ActionShapes {
        rest,
        pointed,
        armed,
    };
    let name = format!("{kind}-menu-{}", command.label);
    Action::new(name, command.label.clone(), icon, shapes)
        .explanation(command.explanation)
        .tone(tone)
        .confirms(command.confirms)
        .starts_group(command.starts_group)
}

/// What the user calls it.
pub fn verb(action: ProcessAction) -> &'static str {
    match action {
        ProcessAction::End => "End",
        ProcessAction::Kill => "Kill",
        ProcessAction::Pause => "Pause",
        ProcessAction::Resume => "Resume",
    }
}

/// The same, in the middle of a sentence.
pub fn infinitive(action: ProcessAction) -> &'static str {
    match action {
        ProcessAction::End => "end",
        ProcessAction::Kill => "kill",
        ProcessAction::Pause => "pause",
        ProcessAction::Resume => "resume",
    }
}

fn describe(failure: &ControlFailure, verb: &str, parts: &str, name: &str) -> SharedString {
    let cause = match &failure.cause {
        FailureCause::Denied => "you do not have permission",
        FailureCause::Missing | FailureCause::Unsupported => "this system does not support it",
        FailureCause::Malformed => "its status could not be read",
        FailureCause::Other(message) => message,
    };
    let ControlFailure { failed, total, .. } = failure;
    match total {
        1 => format!("Could not {verb} {name}: {cause}"),
        _ => format!("Could not {verb} {failed} of the {total} {parts} of {name}: {cause}"),
    }
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn says_what_went_wrong() {
        let failure = |failed, total| ControlFailure {
            failed,
            total,
            cause: FailureCause::Denied,
        };
        assert_eq!(
            describe(&failure(1, 1), "kill", "processes", "init"),
            "Could not kill init: you do not have permission"
        );
        assert_eq!(
            describe(&failure(2, 5), "end", "processes", "bash"),
            "Could not end 2 of the 5 processes of bash: you do not have permission"
        );
    }
}
