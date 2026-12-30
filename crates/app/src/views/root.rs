use gpui::{
    Anchor, App, Context, Div, Entity, IntoElement, Render, StyleRefinement, Subscription, Window,
    div, prelude::*,
};
use gpui_fps::fps_monitor;
use monitor_design::{
    Button, IconButton, NavRail, Switch, Theme, TitleBar, TypeScaleExt, WindowFrame, corner,
    font_family, type_scale,
};

use super::{
    add_server::AddServerDialog,
    appearance::AppearanceDialog,
    chart_span::{self, ChartSpanBar},
    page_menu::PageMenu,
    rename_server::RenameServerDialog,
    server_menu::ServerMenu,
    sidebar::{self, Sidebar},
    system_theme::SystemTheme,
    time_bar::TimeBar,
    workspace::Workspace,
};
use crate::{
    APP_NAME, backend::ConnectionState, config::AppConfig, hub::Hub, servers,
    servers::ServerManager,
};

/// The sidebar and the time bar around the pages.
pub struct RootView {
    pub(super) workspace: Entity<Workspace>,
    title_bar: Entity<TitleBar>,
    appearance: Entity<AppearanceDialog>,
    add_server: Entity<AddServerDialog>,
    rename_server: Entity<RenameServerDialog>,
    page_menu: Entity<PageMenu>,
    server_menu: Entity<ServerMenu>,
    pub(super) sidebar: Sidebar,
    /// Exists only while it is turned on.
    time_bar: Option<Entity<TimeBar>>,
    _servers: Subscription,
    _system_theme: Entity<SystemTheme>,
    _config: Subscription,
}

impl RootView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let servers = ServerManager::global(cx);
        let rename_server = cx.new(|_| RenameServerDialog::default());
        Self {
            workspace: cx.new(Workspace::new),
            title_bar: {
                let chart_span = cx.new(ChartSpanBar::new);
                cx.new(|cx| TitleBar::new(APP_NAME, window, cx).with_extra(chart_span))
            },
            appearance: cx.new(AppearanceDialog::new),
            add_server: cx.new(AddServerDialog::new),
            page_menu: cx.new(PageMenu::new),
            server_menu: cx.new(|cx| ServerMenu::new(rename_server.clone(), cx)),
            rename_server,
            sidebar: Sidebar::default(),
            time_bar: Self::build_time_bar(cx),
            _servers: cx.observe(&servers, |_, _, cx| cx.notify()),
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
    fn nav_rail(&mut self, window: &Window, cx: &mut Context<Self>) -> NavRail {
        let page_menu = self.page_menu.clone();
        let server_menu = self.server_menu.clone();
        let add_server = self.add_server.clone();
        let expanded = sidebar::is_expanded(window, cx);
        self.sidebar
            .rail(window, cx, move |window, cx| {
                add_server.update(cx, |dialog, cx| dialog.show(window, cx));
            })
            .on_context_menu(move |id, index, position, window, cx| {
                if let Some((server_id, page)) = sidebar::clicked(id, index, cx) {
                    page_menu.update(cx, |menu, cx| {
                        menu.show(server_id, page, position, window, cx);
                    });
                }
            })
            .on_machine_menu(move |server_id, position, window, cx| {
                server_menu.update(cx, |menu, cx| {
                    menu.show(server_id, position, window, cx);
                });
            })
            .footer(preferences(
                self.appearance.clone(),
                expanded,
                !TitleBar::is_needed(window),
                cx,
            ))
    }
}

fn connection_banner(cx: &App) -> Option<Div> {
    let state = cx.global::<Hub>().connection_state(cx);
    let server = servers::active_server(cx);
    let scheme = Theme::of(cx);
    enum BannerAction {
        None,
        Retry,
        Reconnect,
        Install { arch: Option<String>, update: bool },
    }
    let (label, bg, fg, action) = match state {
        ConnectionState::Connected => return None,
        // It only takes a moment, and nothing has to be done for it.
        ConnectionState::Connecting if server.is_local => return None,
        ConnectionState::Connecting => (
            format!("Connecting to {}…", server.name),
            scheme.tertiary_container,
            scheme.on_tertiary_container,
            BannerAction::None,
        ),
        ConnectionState::Installing(step) => (
            format!("{}: {step}", server.name),
            scheme.tertiary_container,
            scheme.on_tertiary_container,
            BannerAction::None,
        ),
        ConnectionState::NeedsInstall { arch, outdated } => {
            let (label, update) = match outdated {
                Some((local, remote)) => (
                    format!(
                        "Agent on {} is outdated (v{remote}, app expects v{local})",
                        server.name
                    ),
                    true,
                ),
                None => match &arch {
                    Some(arch) => (
                        format!("Agent is not installed on {} ({arch})", server.name),
                        false,
                    ),
                    None => (format!("Agent is not installed on {}", server.name), false),
                },
            };
            (
                label,
                scheme.secondary_container,
                scheme.on_secondary_container,
                BannerAction::Install { arch, update },
            )
        }
        ConnectionState::Reconnecting(reason) => (
            format!("No connection to {}, trying again: {reason}", server.name),
            scheme.tertiary_container,
            scheme.on_tertiary_container,
            BannerAction::Retry,
        ),
        ConnectionState::Disconnected(reason) => (
            format!("Disconnected from {}: {reason}", server.name),
            scheme.error_container,
            scheme.on_error_container,
            // The agent of this machine comes with the app.
            match server.is_local {
                true => BannerAction::Retry,
                false => BannerAction::Reconnect,
            },
        ),
    };
    Some(
        div()
            .debug_selector(|| "connection-banner".into())
            .flex_none()
            .w_full()
            .mb_2()
            .px_3()
            .py_2()
            .rounded(corner::M)
            .bg(bg)
            .text_color(fg)
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .type_style(type_scale::BODY_SMALL)
                    .child(label),
            )
            .children(match action {
                BannerAction::None => None,
                BannerAction::Retry => Some(
                    div()
                        .flex_none()
                        .debug_selector(|| "retry-now".into())
                        .child(
                            Button::new("retry-now", "Try now")
                                .text()
                                .on_click(|_, _, cx| ServerManager::reconnect(cx)),
                        )
                        .into_any_element(),
                ),
                BannerAction::Reconnect => Some(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap_1()
                        .child(
                            div().debug_selector(|| "reinstall-agent".into()).child(
                                Button::new("reinstall-agent", "Reinstall agent")
                                    .text()
                                    .on_click(|_, _, cx| {
                                        ServerManager::install_agent(None, true, cx);
                                    }),
                            ),
                        )
                        .child(
                            Button::new("reconnect-server", "Reconnect")
                                .text()
                                .on_click(|_, _, cx| ServerManager::reconnect(cx)),
                        )
                        .into_any_element(),
                ),
                BannerAction::Install { arch, update } => {
                    let button_label = if update {
                        "Update agent"
                    } else {
                        "Install agent"
                    };
                    Some(
                        div()
                            .flex_none()
                            .debug_selector(|| "install-agent".into())
                            .child(
                                Button::new("install-agent", button_label)
                                    .filled()
                                    .on_click(move |_, _, cx| {
                                        ServerManager::install_agent(arch.clone(), update, cx);
                                    }),
                            )
                            .into_any_element(),
                    )
                }
            }),
    )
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
                            .flex()
                            .flex_col()
                            .mr(sidebar::MARGIN)
                            .when(!has_title_bar, |pages| pages.mt_2())
                            .when(self.time_bar.is_none(), |pages| pages.mb_2())
                            .children(connection_banner(cx))
                            .child(div().flex_1().min_h_0().child(self.workspace.clone())),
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
                .child(self.appearance.clone())
                .child(self.add_server.clone())
                .child(self.server_menu.clone())
                .child(self.rename_server.clone()),
        )
    }
}

/// The app-wide preferences. In the expanded sidebar, each has a line of its own.
fn preferences(
    appearance: Entity<AppearanceDialog>,
    expanded: bool,
    with_chart_span: bool,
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
        .when(with_chart_span, |area| {
            area.child(chart_span::in_sidebar(expanded, cx))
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
    use monitor_core::ChartSpan;

    use gpui::{Modifiers, MouseButton, TestAppContext, VisualTestContext, px, size};
    use monitor_core::{CpuSnapshot, MemorySnapshot, ProcessListSnapshot, Timestamp};

    use super::*;
    use crate::{
        layout::Page,
        time_machine::TimeMachine,
        views::testing::{click, fake_app},
    };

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
    fn all_charts_can_show_a_longer_time(cx: &mut TestAppContext) {
        let _app = cx.update(fake_app);
        cx.update(|cx| AppConfig::update(cx, |app| app.appearance.reduced_motion = true));
        let (_root, cx) = cx.add_window_view(RootView::new);
        cx.simulate_resize(size(px(1000.), px(900.)));
        for expanded in [true, false] {
            cx.update(|_, cx| {
                AppConfig::update(cx, |app| {
                    app.expanded_sidebar = expanded;
                    app.chart_span = ChartSpan::Minute;
                });
            });
            cx.run_until_parked();
            assert!(cx.debug_bounds("chart-span").is_some());
        }
        // Without the slider, a click goes on to the next one.
        let is_in_sidebar = !cx.update(|window, _| TitleBar::is_needed(window));
        if is_in_sidebar {
            let area = cx.debug_bounds("chart-span").unwrap();
            let button = gpui::point(area.center().x, area.top() + px(16.));
            cx.simulate_click(button, Modifiers::default());
            cx.run_until_parked();
            let span = cx.update(|_, cx| cx.global::<AppConfig>().chart_span);
            assert_eq!(span, ChartSpan::FiveMinutes);
        }
    }

    #[gpui::test]
    fn the_rail_leaves_room_for_the_preferences(cx: &mut TestAppContext) {
        let _app = cx.update(fake_app);
        cx.update(|cx| AppConfig::update(cx, |app| app.expanded_sidebar = true));
        let (_root, cx) = cx.add_window_view(RootView::new);
        // Without the title bar and the shadow: the smallest window, and the usual one.
        let [smallest, usual] = [760. - 72., 1040. - 72.];
        for (expanded, height, fits_all) in [
            (false, smallest, false),
            (false, usual, false),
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

    #[gpui::test]
    fn sidebar_groups_pages_under_my_pc_and_switches_to_remote(cx: &mut TestAppContext) {
        let _app = cx.update(fake_app);
        cx.update(|cx| AppConfig::update(cx, |app| app.expanded_sidebar = true));
        let (_root, cx) = cx.add_window_view(RootView::new);
        cx.simulate_resize(size(px(960.), px(1000.)));
        cx.run_until_parked();

        assert!(cx.debug_bounds("server-local").is_some());
        assert!(cx.debug_bounds("destination-CPU").is_some());
        assert!(cx.debug_bounds("destination-Docker").is_some());

        let remote_id = cx.update(|_, cx| {
            let mut id = String::new();
            AppConfig::update(cx, |app| {
                id = app.servers.add("Prod VPS".into(), "ops@127.0.0.1".into());
            });
            id
        });
        cx.run_until_parked();

        let remote_selector: &'static str = format!("server-{remote_id}").leak();
        let menu_selector: &'static str = format!("server-menu-{remote_id}").leak();
        assert!(cx.debug_bounds(remote_selector).is_some());
        assert!(cx.debug_bounds(menu_selector).is_some());
        assert!(cx.debug_bounds("server-menu-local").is_none());
        assert!(cx.debug_bounds("destination-CPU").is_some());
        assert!(cx.debug_bounds("destination-Docker").is_some());
        assert!(cx.update(|_, cx| cx.global::<Hub>().is_read_only()));
        assert!(cx.debug_bounds("connection-banner").is_some());

        click("server-local", cx);
        assert!(cx.debug_bounds("destination-Docker").is_some());
        assert!(!cx.update(|_, cx| cx.global::<Hub>().is_read_only()));
        assert!(cx.debug_bounds("connection-banner").is_none());
    }

    #[gpui::test]
    fn a_remote_server_can_be_renamed(cx: &mut TestAppContext) {
        let _app = cx.update(fake_app);
        cx.update(|cx| {
            AppConfig::update(cx, |app| {
                app.appearance.reduced_motion = true;
                app.servers.add(String::new(), "ops@127.0.0.1".into());
            });
        });
        let (_root, cx) = cx.add_window_view(RootView::new);
        cx.simulate_resize(size(px(960.), px(1000.)));
        let hub = cx.update(|_, cx| cx.global::<Hub>().clone());
        let name = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| cx.global::<AppConfig>().servers.remote[0].name.clone())
        };
        let set_expanded = |on, cx: &mut VisualTestContext| {
            cx.update(|_, cx| AppConfig::update(cx, |app| app.expanded_sidebar = on));
            cx.run_until_parked();
        };

        set_expanded(true, cx);
        click("server-menu-remote-1", cx);
        click("menu-Rename", cx);
        // The old name is selected, so typing replaces it.
        cx.simulate_input(" Prod ");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(name(cx), "Prod");
        assert!(cx.debug_bounds("confirm-rename").is_none());

        // The collapsed sidebar has no room for the button.
        set_expanded(false, cx);
        right_click("server-remote-1", cx);
        click("menu-Rename", cx);
        cx.simulate_input("Other");
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert_eq!(name(cx), "Prod");
        assert!(cx.debug_bounds("confirm-rename").is_none());

        right_click("server-remote-1", cx);
        click("menu-Rename", cx);
        cx.simulate_keystrokes("backspace");
        click("confirm-rename", cx);
        assert_eq!(name(cx), "ops@127.0.0.1", "it is called by its address");
        assert!(
            cx.update(|_, cx| hub.connection() == cx.global::<Hub>().connection()),
            "a new name needs no new connection"
        );
    }

    #[gpui::test]
    fn in_the_past_the_menu_of_a_server_leaves_the_server_alone(cx: &mut TestAppContext) {
        let _app = cx.update(fake_app);
        cx.update(|cx| {
            AppConfig::update(cx, |app| {
                app.appearance.reduced_motion = true;
                app.servers.add("Prod".into(), "ops@127.0.0.1".into());
            });
        });
        let (_root, cx) = cx.add_window_view(RootView::new);
        cx.simulate_resize(size(px(960.), px(1000.)));
        cx.run_until_parked();
        right_click("server-remote-1", cx);
        assert!(cx.debug_bounds("menu-Uninstall agent").is_some());
        cx.update(|_, cx| {
            TimeMachine::global(cx).update(cx, |machine, cx| machine.go_to(Timestamp::now(), cx));
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("menu-Rename").is_some());
        assert!(cx.debug_bounds("menu-Uninstall agent").is_none());
        assert!(cx.debug_bounds("menu-Update or reinstall agent").is_none());
    }

    #[gpui::test]
    fn adding_a_server_offers_to_keep_all_of_them_connected(cx: &mut TestAppContext) {
        let _app = cx.update(fake_app);
        cx.update(|cx| {
            AppConfig::update(cx, |app| {
                app.servers.keep_connected = true;
                app.expanded_sidebar = true;
                app.appearance.reduced_motion = true;
            });
        });
        let (_root, cx) = cx.add_window_view(RootView::new);
        cx.simulate_resize(size(px(960.), px(1000.)));
        cx.run_until_parked();
        click("add-server", cx);
        for expected in [false, true] {
            click("keep-connected", cx);
            let kept = cx.update(|_, cx| cx.global::<AppConfig>().servers.keep_connected);
            assert_eq!(kept, expected);
        }
        let switch = cx.debug_bounds("keep-connected").unwrap();
        let add = cx.debug_bounds("confirm-add-server").unwrap();
        assert!(switch.bottom() <= add.top() && switch.right() <= add.right() + px(1.));
    }

    #[gpui::test]
    fn needs_install_banner_shows_install_agent_button(cx: &mut TestAppContext) {
        let _app = cx.update(fake_app);
        cx.update(|cx| {
            AppConfig::update(cx, |app| {
                app.servers.selected = app.servers.add(String::new(), "one@test".into());
            });
        });
        let (_root, cx) = cx.add_window_view(RootView::new);
        cx.run_until_parked();
        let hub = cx.update(|_, cx| cx.global::<Hub>().clone());
        assert!(hub.is_read_only(), "it is of the server");
        assert!(cx.debug_bounds("install-agent").is_none());

        cx.update(|_, cx| {
            hub.set_connection(
                ConnectionState::NeedsInstall {
                    arch: Some("x86_64".into()),
                    outdated: None,
                },
                cx,
            );
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("connection-banner").is_some());
        assert!(cx.debug_bounds("install-agent").is_some());

        cx.update(|_, cx| {
            hub.set_connection(ConnectionState::Disconnected("oops".into()), cx);
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("reinstall-agent").is_some());

        cx.update(|_, cx| {
            hub.set_connection(ConnectionState::Reconnecting("oops".into()), cx);
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("retry-now").is_some());
        assert!(cx.debug_bounds("reinstall-agent").is_none());
    }

    /// In a sandbox, it has an agent too, but one that comes with the app.
    #[gpui::test]
    fn there_is_nothing_to_install_on_this_machine(cx: &mut TestAppContext) {
        let (hub, _engine, _wakes) = cx.update(fake_app);
        let (_root, cx) = cx.add_window_view(RootView::new);
        cx.update(|_, cx| hub.set_connection(ConnectionState::Connecting, cx));
        cx.run_until_parked();
        assert!(cx.debug_bounds("connection-banner").is_none());

        let lost = ConnectionState::Disconnected("oops".into());
        cx.update(|_, cx| hub.set_connection(lost, cx));
        cx.run_until_parked();
        assert!(cx.debug_bounds("retry-now").is_some());
        assert!(cx.debug_bounds("reinstall-agent").is_none());
    }
}
