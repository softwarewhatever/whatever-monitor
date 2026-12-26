use std::time::Duration;

use gpui::{App, Context, Subscription, Window, WindowAppearance};

use super::appearance::change;
use crate::config::AppConfig;

/// Makes the app dark or light whenever the system becomes so, if the user wants that. Keep it as
/// long as the window.
///
/// The mode the system had is saved with the config, so that the app starts in it.
pub struct SystemTheme {
    /// Whether the system has had the time to say what it is.
    is_settled: bool,
    _changes: Subscription,
}

pub fn is_dark(appearance: WindowAppearance) -> bool {
    match appearance {
        WindowAppearance::Dark | WindowAppearance::VibrantDark => true,
        WindowAppearance::Light | WindowAppearance::VibrantLight => false,
    }
}

impl SystemTheme {
    /// On Linux the answer takes a moment. Until then GPUI says that the system is light, and even
    /// that it has just changed. If there is no answer at all, light it is.
    const SETTLES_AFTER: Duration = Duration::from_millis(500);

    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(Self::SETTLES_AFTER).await;
            // Fails only if the window is gone.
            let _ = this.update_in(cx, |this, window, cx| {
                this.is_settled = true;
                this.follow(window.appearance(), cx);
            });
        })
        .detach();
        Self {
            is_settled: false,
            _changes: cx.observe_window_appearance(window, |this, window, cx| {
                this.follow(window.appearance(), cx);
            }),
        }
    }

    fn follow(&self, system: WindowAppearance, cx: &mut App) {
        let dark = is_dark(system);
        let is_known = self.is_settled || dark;
        let current = cx.global::<AppConfig>().appearance;
        if is_known && current.follow_system && current.dark != dark {
            change(cx, |look| look.dark = dark);
        }
    }
}

#[cfg(test)]
mod tests {
    use gpui::{AppContext, Entity, TestAppContext};

    use super::*;
    use crate::views::testing::fake_app;

    /// With the app in dark, as it was when it was closed.
    fn start(follow_system: bool, cx: &mut TestAppContext) -> Entity<SystemTheme> {
        let _app = cx.update(fake_app);
        cx.update(|cx| {
            change(cx, |look| {
                look.reduced_motion = true;
                look.follow_system = follow_system;
                look.dark = true;
            });
        });
        let window = cx.add_window(|_, _| gpui::Empty);
        let theme = window.update(cx, |_, window, cx| {
            cx.new(|cx| SystemTheme::new(window, cx))
        });
        theme.unwrap()
    }

    fn app_is_dark(cx: &mut TestAppContext) -> bool {
        cx.update(|cx| cx.global::<AppConfig>().appearance.dark)
    }

    fn settle(cx: &mut TestAppContext) {
        cx.executor().advance_clock(SystemTheme::SETTLES_AFTER);
        cx.run_until_parked();
    }

    fn say(theme: &Entity<SystemTheme>, system: WindowAppearance, cx: &mut TestAppContext) {
        theme.update(cx, |theme, cx| theme.follow(system, cx));
    }

    #[gpui::test]
    fn the_app_follows_the_system(cx: &mut TestAppContext) {
        let theme = start(true, cx);
        say(&theme, WindowAppearance::Light, cx);
        assert!(app_is_dark(cx), "it may only not be known yet");
        // The system of the tests is light.
        settle(cx);
        assert!(!app_is_dark(cx));
        say(&theme, WindowAppearance::Dark, cx);
        assert!(app_is_dark(cx));
        say(&theme, WindowAppearance::Light, cx);
        assert!(!app_is_dark(cx));
    }

    #[gpui::test]
    fn a_dark_system_is_followed_at_once(cx: &mut TestAppContext) {
        let theme = start(true, cx);
        cx.update(|cx| change(cx, |look| look.dark = false));
        say(&theme, WindowAppearance::Dark, cx);
        assert!(app_is_dark(cx));
    }

    #[gpui::test]
    fn what_the_user_chose_stays(cx: &mut TestAppContext) {
        let theme = start(false, cx);
        settle(cx);
        say(&theme, WindowAppearance::Light, cx);
        assert!(app_is_dark(cx));
    }
}
