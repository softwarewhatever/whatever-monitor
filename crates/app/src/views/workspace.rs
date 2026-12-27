use gpui::{
    AnyView, Context, Div, IntoElement, Pixels, Render, Size, Subscription, Window, div,
    prelude::*, px,
};
use monitor_design::{Splitter, SurfaceCard, SurfaceLevel};

use super::page::adaptive;
use crate::{
    config::AppConfig,
    layout::{Layout, Page},
    servers,
};

/// The pages of the config's [`Layout`]. Only those exist, so closing one ends its subscriptions.
pub struct Workspace {
    server_id: String,
    panes: Vec<Pane>,
    /// The split while it is being dragged. The config gets it at the end, not on every move.
    dragged_split: Option<f32>,
    _config: Subscription,
}

struct Pane {
    page: Page,
    view: AnyView,
}

impl Workspace {
    /// The narrowest a page can be next to another one.
    const MIN_PANE_WIDTH: Pixels = px(320.);
    /// What `Splitter` puts between the panes.
    const HANDLE_WIDTH: Pixels = px(8.);

    pub fn new(cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            server_id: cx.global::<AppConfig>().servers.selected.clone(),
            panes: Vec::new(),
            dragged_split: None,
            _config: cx.observe_global::<AppConfig>(Self::follow_config),
        };
        this.follow_config(cx);
        this
    }

    /// Keeps the views of pages that are still shown on the same server, so they do not lose their
    /// place. When switching servers, rebuilds them against the new `Hub`, except those that are about
    /// all servers.
    fn follow_config(&mut self, cx: &mut Context<Self>) {
        let config = cx.global::<AppConfig>();
        let selected_server = config.servers.selected.clone();
        let available = servers::available_pages(cx);
        let mut wanted: Vec<Page> = config
            .layout
            .pages()
            .filter(|page| page.is_global() || available.contains(page))
            .collect();
        if wanted.is_empty()
            && let Some(&first) = available.first()
        {
            wanted.push(first);
        }
        let server_changed = self.server_id != selected_server;
        if !server_changed
            && wanted
                .iter()
                .copied()
                .eq(self.panes.iter().map(|pane| pane.page))
        {
            return;
        }
        self.server_id = selected_server;
        let mut previous = std::mem::take(&mut self.panes);
        previous.retain(|pane| !server_changed || pane.page.is_global());
        self.panes = wanted
            .into_iter()
            .map(
                |page| match previous.iter().position(|pane| pane.page == page) {
                    Some(index) => previous.swap_remove(index),
                    None => Pane {
                        page,
                        view: page.build(cx),
                    },
                },
            )
            .collect();
        cx.notify();
    }

    #[cfg(test)]
    pub fn view(&self, page: Page) -> Option<AnyView> {
        let pane = self.panes.iter().find(|pane| pane.page == page)?;
        Some(pane.view.clone())
    }

    /// What the pages of `layout` need.
    pub fn min_width(layout: &Layout) -> Pixels {
        if layout.is_split() {
            Self::MIN_PANE_WIDTH * 2. + Self::HANDLE_WIDTH
        } else {
            Self::MIN_PANE_WIDTH
        }
    }

    /// The width of the first of two panes. Neither gets too narrow, whatever the split.
    fn first_width(split: f32, width: Pixels) -> Pixels {
        let available = width - Self::HANDLE_WIDTH;
        (available * split)
            .min(available - Self::MIN_PANE_WIDTH)
            .max(Self::MIN_PANE_WIDTH)
    }

    fn content(&mut self, size: Size<Pixels>, cx: &mut Context<Self>) -> Div {
        let content = div().size_full();
        match self.panes.as_slice() {
            [first, second] => {
                let layout: Layout = cx.global::<AppConfig>().layout;
                let split = self.dragged_split.unwrap_or(layout.split());
                let available = size.width - Self::HANDLE_WIDTH;
                let drag = cx.weak_entity();
                let end = cx.weak_entity();
                content.child(
                    Splitter::horizontal("split", Self::first_width(split, size.width))
                        .min(Self::MIN_PANE_WIDTH)
                        .max(available - Self::MIN_PANE_WIDTH)
                        .pill(true)
                        .first(first.element())
                        .second(second.element())
                        // Both fail only if the window is already closing.
                        .on_resize(move |width, _, cx| {
                            let _ = drag.update(cx, |this, cx| {
                                this.dragged_split = Some(width / available);
                                cx.notify();
                            });
                        })
                        .on_resize_end(move |_, _, cx| {
                            let split = end.update(cx, |this, _| this.dragged_split.take());
                            if let Ok(Some(split)) = split {
                                AppConfig::update(cx, |app| app.layout.set_split(split));
                            }
                        }),
                )
            }
            panes => content.children(panes.iter().map(Pane::element)),
        }
    }
}

impl Pane {
    fn element(&self) -> Div {
        let label = self.page.label();
        div()
            .debug_selector(|| format!("pane-{label}"))
            .size_full()
            .child(SurfaceCard::new(SurfaceLevel::Default).child(self.view.clone()))
    }
}

impl Render for Workspace {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        adaptive(cx, Self::content)
    }
}

#[cfg(test)]
mod tests {
    use gpui::{Modifiers, MouseButton, TestAppContext, VisualTestContext, point, size};

    use super::*;
    use crate::views::{RootView, testing::fake_app};

    fn split_window(cx: &mut TestAppContext) -> &mut VisualTestContext {
        cx.update(|cx| {
            AppConfig::update(cx, |app| app.layout.show_beside(Page::Cpu, Page::Memory));
        });
        let (_root, cx) = cx.add_window_view(RootView::new);
        cx.simulate_resize(size(px(1000.), px(800.)));
        cx.run_until_parked();
        cx
    }

    #[gpui::test]
    fn dragging_the_handle_moves_the_split_and_keeps_it(cx: &mut TestAppContext) {
        let _app = cx.update(fake_app);
        let cx = split_window(cx);
        let cpu = cx.debug_bounds("pane-CPU").unwrap();
        let memory = cx.debug_bounds("pane-Memory").unwrap();
        assert_eq!(cpu.size.width, memory.size.width);
        assert_eq!(cpu.right() + Workspace::HANDLE_WIDTH, memory.left());

        let split =
            |cx: &mut VisualTestContext| cx.update(|_, cx| cx.global::<AppConfig>().layout.split());
        let handle = point(cpu.right() + px(4.), cpu.center().y);
        let target = handle + point(px(50.), px(0.));
        cx.simulate_mouse_down(handle, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_move(target, MouseButton::Left, Modifiers::default());
        cx.run_until_parked();
        let dragged = cx.debug_bounds("pane-CPU").unwrap();
        assert!((dragged.right() - cpu.right() - px(50.)).abs() <= px(1.));
        assert_eq!(split(cx), 0.5, "not before the end");

        cx.simulate_mouse_up(target, MouseButton::Left, Modifiers::default());
        cx.run_until_parked();
        assert!(split(cx) > 0.5);
        assert_eq!(cx.debug_bounds("pane-CPU").unwrap(), dragged);
    }

    #[test]
    fn neither_pane_gets_too_narrow() {
        let width = Workspace::first_width;
        assert_eq!(width(0.5, px(1008.)), px(500.));
        assert_eq!(width(0., px(1008.)), px(320.));
        assert_eq!(width(1., px(1008.)), px(680.));
    }
}
