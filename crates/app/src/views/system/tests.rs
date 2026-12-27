use gpui::{TestAppContext, VisualTestContext, size};
use monitor_core::{CpuSnapshot, NetworkSnapshot};

use super::*;
use crate::{
    backend::EventReceiver,
    views::{
        RootView,
        testing::{click, fake_app, take_renders},
    },
};

const SECTIONS: [&str; 5] = [
    Overview::NAME,
    Usage::NAME,
    Hardware::NAME,
    Storage::NAME,
    Network::NAME,
];

fn selector(part: &str, section: &str) -> &'static str {
    format!("{part}-{section}").leak()
}

fn show_page(cx: &mut TestAppContext) {
    cx.update(|cx| AppConfig::update(cx, |app| app.layout.show_alone(Page::System)));
}

/// The page needs seven topics.
fn deliver(hub: &Hub, events: &EventReceiver, cx: &mut VisualTestContext) {
    for _ in 0..7 {
        cx.update(|_, cx| hub.deliver_next(events, cx));
    }
    cx.run_until_parked();
}

/// Checks that no section is cut short or leaves a gap, at any width.
fn assert_heights(cx: &mut VisualTestContext) {
    for width in [1400., 960., 700., 400.] {
        // Tall enough not to scroll.
        cx.simulate_resize(size(px(width), px(4000.)));
        cx.run_until_parked();
        for section in SECTIONS {
            let area = cx.debug_bounds(selector("area", section)).unwrap();
            let content = cx.debug_bounds(selector("section", section)).unwrap();
            assert_eq!(content.size, area.size, "{section}, {width} px wide");
        }
    }
}

#[gpui::test]
fn every_section_gets_the_height_it_needs(cx: &mut TestAppContext) {
    let (hub, _engine, wakes) = cx.update(fake_app);
    show_page(cx);
    let (_root, cx) = cx.add_window_view(RootView::new);
    // Also while there is nothing to show, which is what a moment without recordings looks like.
    assert_heights(cx);
    deliver(&hub, &wakes, cx);
    assert_heights(cx);
    cx.update(|_, cx| AppConfig::update(cx, |app| app.system.virtual_adapters = true));
    assert_heights(cx);
}

#[gpui::test]
fn a_hidden_section_needs_no_collectors(cx: &mut TestAppContext) {
    let (hub, _engine, wakes) = cx.update(fake_app);
    show_page(cx);
    let (_root, cx) = cx.add_window_view(RootView::new);
    deliver(&hub, &wakes, cx);
    for section in SECTIONS {
        assert!(cx.debug_bounds(selector("section", section)).is_some());
        click(selector("toggle", section), cx);
        assert!(cx.debug_bounds(selector("section", section)).is_none());
    }
    assert_eq!(hub.subscriber_count::<CpuSnapshot>(), 0);
    assert_eq!(hub.subscriber_count::<NetworkSnapshot>(), 0);
    assert!(cx.debug_bounds("toggle-Virtual adapters").is_none());
    click("toggle-Network", cx);
    assert_eq!(hub.subscriber_count::<NetworkSnapshot>(), 1);
}

#[gpui::test]
fn virtual_adapters_are_shown_on_request(cx: &mut TestAppContext) {
    let (hub, _engine, wakes) = cx.update(fake_app);
    show_page(cx);
    let (_root, cx) = cx.add_window_view(RootView::new);
    deliver(&hub, &wakes, cx);
    cx.simulate_resize(size(px(1000.), px(4000.)));
    cx.run_until_parked();
    assert!(cx.debug_bounds("adapter-enp34s0").is_some());
    assert!(cx.debug_bounds("adapter-docker0").is_none());
    click("toggle-Virtual adapters", cx);
    assert!(cx.debug_bounds("adapter-docker0").is_some());
}

#[gpui::test]
fn a_gauge_opens_its_page(cx: &mut TestAppContext) {
    let (hub, _engine, wakes) = cx.update(fake_app);
    show_page(cx);
    let (_root, cx) = cx.add_window_view(RootView::new);
    deliver(&hub, &wakes, cx);
    click("usage-Storage", cx);
    let layout = cx.update(|_, cx| cx.global::<AppConfig>().layout);
    assert_eq!(layout.pages().collect::<Vec<_>>(), [Page::Disks]);
}

#[gpui::test]
fn hardware_cards_open_their_detail_tabs(cx: &mut TestAppContext) {
    use crate::config::{CpuTab, GpuTab, MemoryTab};

    let (hub, _engine, wakes) = cx.update(fake_app);
    show_page(cx);
    let (_root, cx) = cx.add_window_view(RootView::new);
    deliver(&hub, &wakes, cx);
    cx.simulate_resize(size(px(1200.), px(2400.)));
    cx.run_until_parked();

    click("hardware-Processor", cx);
    assert_eq!(
        cx.update(|_, cx| cx.global::<AppConfig>().layout.pages().collect::<Vec<_>>()),
        [Page::Cpu]
    );
    assert_eq!(
        cx.update(|_, cx| cx.global::<AppConfig>().cpu.tab),
        CpuTab::Hardware
    );
    assert!(cx.debug_bounds("cpu-hardware").is_some());

    show_page(cx);
    cx.run_until_parked();
    click("hardware-Memory", cx);
    assert_eq!(
        cx.update(|_, cx| cx.global::<AppConfig>().memory.tab),
        MemoryTab::Hardware
    );
    assert!(cx.debug_bounds("memory-hardware").is_some());

    show_page(cx);
    cx.run_until_parked();
    click("hardware-Graphics-1", cx);
    assert_eq!(
        cx.update(|_, cx| cx.global::<AppConfig>().gpu.tab),
        GpuTab::Hardware
    );
    assert_eq!(cx.update(|_, cx| cx.global::<AppConfig>().gpu.selected), 1);
    assert!(cx.debug_bounds("gpu-hardware").is_some());

    show_page(cx);
    cx.run_until_parked();
    click("hardware-Motherboard", cx);
    assert_eq!(
        cx.update(|_, cx| cx.global::<AppConfig>().system.tab),
        SystemTab::Motherboard
    );
    assert!(cx.debug_bounds("motherboard-hardware").is_some());
}

#[gpui::test]
fn an_animation_frame_rebuilds_only_its_own_section(cx: &mut TestAppContext) {
    let (hub, _engine, wakes) = cx.update(fake_app);
    show_page(cx);
    let (root, cx) = cx.add_window_view(RootView::new);
    deliver(&hub, &wakes, cx);
    let page = root.read_with(cx, |root, cx| root.workspace.read(cx).view(Page::System));
    let page = page.unwrap().downcast::<SystemPage>().unwrap();
    let usage = page.read_with(cx, |page, _| page.usage.clone().unwrap());
    take_renders();
    usage.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    assert_eq!(take_renders(), [("Usage", 1)].into());
}

#[gpui::test]
fn motherboard_tab_overflows_to_scroll_in_a_short_window(cx: &mut TestAppContext) {
    let (hub, _engine, wakes) = cx.update(fake_app);
    cx.update(|cx| {
        AppConfig::update(cx, |app| {
            app.layout.show_alone(Page::System);
            app.system.tab = SystemTab::Motherboard;
        });
    });
    let (_root, cx) = cx.add_window_view(RootView::new);
    // The Motherboard tab subscribes to 4 topics: system, cpu, memory, gpus.
    for _ in 0..4 {
        cx.update(|_, cx| hub.deliver_next(&wakes, cx));
    }
    cx.run_until_parked();
    cx.simulate_resize(size(px(800.), px(400.)));
    cx.run_until_parked();
    let page = cx.debug_bounds("system-page").unwrap();
    let content = cx.debug_bounds("motherboard-hardware").unwrap();
    assert!(
        content.size.height > page.size.height,
        "expected motherboard content ({:?}) to exceed viewport ({:?})",
        content.size.height,
        page.size.height
    );
}

#[test]
fn a_computer_that_says_nothing_is_unknown() {
    assert_eq!(summary(&SystemSnapshot::default()), "Unknown computer");
}
