use gpui::{
    Anchor, App, Context, Div, Entity, IntoElement, Render, StyleRefinement, Subscription, Window,
    div, prelude::*,
};
use gpui_fps::fps_monitor;
use monitor_design::{
    IconButton, NavRail, Switch, Theme, TitleBar, TypeScaleExt, WindowFrame, font_family,
    type_scale,
};

use super::{
    appearance::AppearanceDialog,
    page_menu::PageMenu,
    sidebar::{self, Sidebar},
    system_theme::SystemTheme,
    time_bar::TimeBar,
    workspace::Workspace,
};
use crate::{APP_NAME, config::AppConfig, layout::Page};

/// The sidebar and the time bar around the pages.
pub struct RootView {
    pub(super) workspace: Entity<Workspace>,
    title_bar: Entity<TitleBar>,
    appearance: Entity<AppearanceDialog>,
    page_menu: Entity<PageMenu>,
    sidebar: Sidebar,
    /// Exists only while it is turned on.
    time_bar: Option<Entity<TimeBar>>,
    _system_theme: Entity<SystemTheme>,
    _config: Subscription,
}

impl RootView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self {
            workspace: cx.new(Workspace::new),
            title_bar: cx.new(|cx| TitleBar::new(APP_NAME, window, cx)),
            appearance: cx.new(AppearanceDialog::new),
            page_menu: cx.new(PageMenu::new),
            sidebar: Sidebar::default(),
            time_bar: Self::build_time_bar(cx),
            _system_theme: cx.new(|cx| SystemTheme::new(window, cx)),
            _config: cx.observe_global::<AppConfig>(|this, cx| {
                let wanted = cx.global::<AppConfig>().history.time_bar;
                if wanted != this.time_bar.is_some() {
                    this.time_bar = Self::build_time_bar(cx);
                }
                cx.notify();
            }),
        }
    }

    fn build_time_bar(cx: &mut Context<Self>) -> Option<Entity<TimeBar>> {
        let wanted = cx.global::<AppConfig>().history.time_bar;
        wanted.then(|| cx.new(TimeBar::new))
    }

    /// A click shows a page alone. A right click offers to show it next to another.
    fn nav_rail(&mut self, window: &Window, cx: &mut App) -> NavRail {
        let page_menu = self.page_menu.clone();
        let expanded = sidebar::is_expanded(window, cx);
        self.sidebar
            .rail(window, cx)
            .on_context_menu(move |index, position, window, cx| {
                page_menu.update(cx, |menu, cx| {
                    menu.show(Page::ALL[index], position, window, cx);
                });
            })
            .footer(preferences(self.appearance.clone(), expanded, cx))
    }
}

impl Render for RootView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let show_fps = cx.global::<AppConfig>().show_fps;
        let foreground = Theme::of(cx).on_surface;
        let has_title_bar = TitleBar::is_needed(window);

        let body = div()
            .w_full()
            .flex_1()
            .min_h_0()
            .flex()
            .child(self.nav_rail(window, cx))
            .child(
                // Not cached: redrawing a cached view turns caching off for everything inside it, and
                // pages contain cached views of their own.
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .mr(sidebar::MARGIN)
                            .when(!has_title_bar, |pages| pages.mt_2())
                            .when(self.time_bar.is_none(), |pages| pages.mb_2())
                            .child(self.workspace.clone()),
                    )
                    .children(self.time_bar.clone().map(|bar| {
                        bar.cached(
                            StyleRefinement::default()
                                .w_full()
                                .flex_none()
                                .h(TimeBar::HEIGHT),
                        )
                    })),
            );

        WindowFrame::new(
            div()
                .relative()
                .size_full()
                .flex()
                .flex_col()
                .text_color(foreground)
                .font_family(font_family())
                .when(has_title_bar, |root| {
                    let style = StyleRefinement::default().w_full().flex_none();
                    root.child(self.title_bar.clone().cached(style.h(TitleBar::HEIGHT)))
                })
                .child(body)
                .when(show_fps, |root| {
                    root.child(fps_monitor(window, cx).anchor(Anchor::BottomRight))
                })
                .child(self.page_menu.clone())
                .child(self.appearance.clone()),
        )
    }
}

/// The app-wide preferences. In the expanded sidebar, each has a line of its own.
fn preferences(
    appearance: Entity<AppearanceDialog>,
    expanded: bool,
    cx: &App,
) -> impl IntoElement + use<> {
    let config = cx.global::<AppConfig>();
    div()
        .flex()
        .flex_col()
        // Collapsed, every page fits above it at the window's usual height, but only just.
        .map(|area| {
            if expanded {
                area.gap_1()
            } else {
                area.gap_0p5()
            }
        })
        .child(
            labeled(
                "Theme",
                expanded,
                IconButton::new("open-appearance", "palette")
                    .tonal()
                    .on_click(move |_, window, cx| {
                        appearance.update(cx, |dialog, cx| dialog.show(window, cx));
                    }),
                cx,
            )
            .debug_selector(|| "open-appearance".into()),
        )
        .child(preference(
            "Time",
            expanded,
            config.history.time_bar,
            cx,
            |config, on| {
                config.history.time_bar = on;
            },
        ))
        .child(preference(
            "FPS",
            expanded,
            config.show_fps,
            cx,
            |config, on| {
                config.show_fps = on;
            },
        ))
        .child(preference(
            "Smooth",
            expanded,
            config.smooth_slides,
            cx,
            |config, on| {
                config.smooth_slides = on;
            },
        ))
}

fn preference(
    label: &'static str,
    expanded: bool,
    on: bool,
    cx: &App,
    set: fn(&mut AppConfig, bool),
) -> impl IntoElement + use<> {
    let switch = Switch::new(label, on)
        .on_toggle(move |on, _, cx| AppConfig::update(cx, |config| set(config, on)));
    labeled(label, expanded, switch, cx)
}

/// The label is under the control, or before it if there is room.
fn labeled(label: &'static str, expanded: bool, control: impl IntoElement, cx: &App) -> Div {
    let text = div()
        .type_style(type_scale::LABEL_MEDIUM)
        .text_color(Theme::of(cx).on_surface_variant)
        .child(label);
    let line = div()
        .flex()
        .items_center()
        .debug_selector(|| format!("preference-{label}"));
    if expanded {
        line.justify_between().px_5().child(text).child(control)
    } else {
        line.flex_col().gap_1().child(control).child(text)
    }
}

#[cfg(test)]
mod tests {
    use gpui::{Modifiers, MouseButton, TestAppContext, VisualTestContext, px, size};
    use monitor_core::{CpuSnapshot, MemorySnapshot, ProcessListSnapshot};

    use super::*;
    use crate::views::testing::{click, fake_app};

    fn right_click(selector: &'static str, cx: &mut VisualTestContext) {
        let position = cx.debug_bounds(selector).expect(selector).center();
        cx.simulate_mouse_down(position, MouseButton::Right, Modifiers::default());
        cx.simulate_mouse_up(position, MouseButton::Right, Modifiers::default());
        cx.run_until_parked();
    }

    #[gpui::test]
    fn only_the_visible_pages_are_subscribed(cx: &mut TestAppContext) {
        let (hub, _engine, _wakes) = cx.update(fake_app);
        // Without motion, the menu does not take time to appear.
        cx.update(|cx| AppConfig::update(cx, |app| app.appearance.reduced_motion = true));
        let subscribed = || {
            (
                hub.subscriber_count::<CpuSnapshot>() > 0,
                hub.subscriber_count::<MemorySnapshot>() > 0,
                hub.subscriber_count::<ProcessListSnapshot>() > 0,
            )
        };
        let (root, cx) = cx.add_window_view(RootView::new);
        cx.run_until_parked();
        assert_eq!(subscribed(), (true, false, false));

        click("destination-Processes", cx);
        assert_eq!(subscribed(), (false, false, true));
        click("destination-CPU", cx);
        assert_eq!(subscribed(), (true, false, false));
        assert!(cx.debug_bounds("close-CPU").is_none(), "it is the only one");
        let cpu_page = |cx: &mut VisualTestContext| {
            let workspace = root.read_with(cx, |root, _| root.workspace.clone());
            // Only the ID: a handle would keep the page alive.
            workspace.read_with(cx, |workspace, _| {
                workspace.view(Page::Cpu).unwrap().entity_id()
            })
        };
        let before = cpu_page(cx);

        right_click("destination-Memory", cx);
        click("menu-Split view with CPU", cx);
        assert_eq!(subscribed(), (true, true, false));
        assert_eq!(cpu_page(cx), before, "splitting does not rebuild a page");
        assert!(cx.debug_bounds("menu-Split view with CPU").is_none());

        click("close-CPU", cx);
        assert_eq!(subscribed(), (false, true, false));
        assert!(cx.debug_bounds("close-Memory").is_none());
    }

    #[gpui::test]
    fn the_page_menu_goes_away_without_a_choice(cx: &mut TestAppContext) {
        let _app = cx.update(fake_app);
        cx.update(|cx| AppConfig::update(cx, |app| app.appearance.reduced_motion = true));
        let (_root, cx) = cx.add_window_view(RootView::new);
        cx.run_until_parked();
        const ITEM: &str = "menu-Split view with CPU";

        right_click("destination-Memory", cx);
        assert!(cx.debug_bounds(ITEM).is_some());
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(cx.debug_bounds(ITEM).is_none());

        right_click("destination-Memory", cx);
        // Another right click moves it.
        right_click("destination-Processes", cx);
        assert!(cx.debug_bounds(ITEM).is_some());
        // Not on Processes, where the corner of the menu is.
        click("destination-CPU", cx);
        assert!(cx.debug_bounds(ITEM).is_none());
    }

    #[gpui::test]
    fn the_rail_leaves_room_for_the_preferences(cx: &mut TestAppContext) {
        let _app = cx.update(fake_app);
        let (_root, cx) = cx.add_window_view(RootView::new);
        // Without the title bar and the shadow: the smallest window, and the usual one.
        let [smallest, usual] = [760. - 72., 1040. - 72.];
        for (expanded, height, fits_all) in [
            (false, smallest, false),
            (false, usual, true),
            (true, smallest, false),
            (true, usual, true),
        ] {
            cx.update(|_, cx| AppConfig::update(cx, |app| app.expanded_sidebar = expanded));
            cx.simulate_resize(size(px(960.), px(height)));
            cx.run_until_parked();
            let last = cx.debug_bounds("preference-Smooth").unwrap();
            assert!(last.bottom() <= px(height), "{last:?}");
            let first = cx.debug_bounds("open-appearance").unwrap();
            let page = cx.debug_bounds("destination-Failures").unwrap();
            // With the space between them, or else the last one is cut.
            let fits = page.bottom() + px(8.) <= first.top();
            assert_eq!(fits, fits_all, "{page:?} {first:?}");
        }
    }
}
