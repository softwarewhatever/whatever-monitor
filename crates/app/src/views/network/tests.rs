use gpui::{TestAppContext, VisualTestContext, px, size};
use monitor_core::{Timestamp, TrafficHistorySnapshot, TrafficSpan};

use super::*;
use crate::{
    backend::EventReceiver,
    time_machine::TimeMachine,
    views::{
        RootView,
        testing::{click, fake_app, fake_network, take_renders},
    },
};

fn show_page(cx: &mut TestAppContext) {
    cx.update(|cx| AppConfig::update(cx, |app| app.layout.show_alone(Page::Network)));
}

/// The page needs both of its topics.
fn deliver(hub: &Hub, events: &EventReceiver, cx: &mut VisualTestContext) {
    for _ in 0..2 {
        cx.update(|_, cx| hub.deliver_next(events, cx));
    }
    cx.simulate_resize(size(px(900.), px(1600.)));
    cx.run_until_parked();
}

#[gpui::test]
fn the_toggles_change_what_is_shown(cx: &mut TestAppContext) {
    let (hub, _engine, wakes) = cx.update(fake_app);
    show_page(cx);
    let (_root, cx) = cx.add_window_view(RootView::new);
    deliver(&hub, &wakes, cx);
    for (toggle, part) in [
        ("toggle-Chart", "NetworkChart"),
        ("toggle-Details", "network-details"),
        ("toggle-History", "traffic-history"),
    ] {
        assert!(cx.debug_bounds(part).is_some(), "{part}");
        click(toggle, cx);
        assert!(cx.debug_bounds(part).is_none(), "{part}");
    }
    assert_eq!(hub.subscriber_count::<TrafficHistorySnapshot>(), 0);
}

#[gpui::test]
fn virtual_adapters_can_be_chosen_only_while_they_are_offered(cx: &mut TestAppContext) {
    let (hub, _engine, wakes) = cx.update(fake_app);
    show_page(cx);
    let (_root, cx) = cx.add_window_view(RootView::new);
    deliver(&hub, &wakes, cx);
    assert!(cx.debug_bounds("network-docker0").is_none());
    click("toggle-Virtual adapters", cx);
    assert!(cx.debug_bounds("traffic-bars").is_some());
    click("network-docker0", cx);
    // Nothing was counted for it.
    for part in ["traffic-bars", "traffic-spans"] {
        assert!(cx.debug_bounds(part).is_none(), "{part}");
    }
    click("toggle-Virtual adapters", cx);
    assert!(cx.debug_bounds("traffic-bars").is_some(), "the other one");
}

#[gpui::test]
fn the_command_can_be_copied_but_not_in_the_past(cx: &mut TestAppContext) {
    let (hub, _engine, wakes) = cx.update(fake_app);
    show_page(cx);
    let (_root, cx) = cx.add_window_view(RootView::new);
    deliver(&hub, &wakes, cx);
    assert!(cx.debug_bounds("traffic-setup").is_some());
    assert!(cx.debug_bounds("traffic-bars").is_some(), "what it counted");
    click("copy-0", cx);
    let copied = cx.update(|_, cx| cx.read_from_clipboard()).unwrap();
    assert_eq!(copied.text().as_deref(), Some("sudo start it"));

    cx.update(|_, cx| {
        TimeMachine::global(cx).update(cx, |machine, cx| machine.go_to(Timestamp(1), cx));
    });
    cx.run_until_parked();
    for part in ["traffic-setup", "traffic-bars", "network-details"] {
        assert!(cx.debug_bounds(part).is_none(), "{part}");
    }
    assert!(cx.debug_bounds("traffic-history").is_some());
    cx.update(|_, cx| {
        TimeMachine::global(cx).update(cx, |machine, cx| machine.go_live(cx));
    });
}

#[gpui::test]
fn each_period_has_a_bar_at_any_width(cx: &mut TestAppContext) {
    let (hub, _engine, wakes) = cx.update(fake_app);
    show_page(cx);
    let (_root, cx) = cx.add_window_view(RootView::new);
    deliver(&hub, &wakes, cx);
    for (span, last, next) in [
        (TrafficSpan::Hours, "bar-23", "bar-24"),
        (TrafficSpan::Days, "bar-29", "bar-30"),
        (TrafficSpan::Months, "bar-11", "bar-12"),
    ] {
        cx.update(|_, cx| AppConfig::update(cx, |app| app.network.span = span));
        for width in [1200., 380.] {
            cx.simulate_resize(size(px(width), px(2000.)));
            cx.run_until_parked();
            let bars = cx.debug_bounds("traffic-bars").unwrap();
            let bar = cx.debug_bounds(last).unwrap();
            assert!(cx.debug_bounds(next).is_none());
            assert!(bar.right() <= bars.right(), "{width} px wide");
            assert!(bar.size.width > px(4.), "{width} px wide");
        }
    }
}

#[gpui::test]
fn the_bars_are_not_redrawn_with_the_chart(cx: &mut TestAppContext) {
    let (hub, _engine, wakes) = cx.update(fake_app);
    show_page(cx);
    let (root, cx) = cx.add_window_view(RootView::new);
    deliver(&hub, &wakes, cx);
    let page = root.read_with(cx, |root, cx| root.workspace.read(cx).view(Page::Network));
    let page = page.unwrap().downcast::<NetworkPage>().unwrap();
    let chart = page.read_with(cx, |page, _| page.chart.clone());
    take_renders();
    chart.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    assert_eq!(take_renders(), [("NetworkChart", 1)].into());
}

#[test]
fn an_adapter_that_is_gone_is_replaced_by_one_that_is_connected() {
    let mut config = AppConfig::default().network;
    let mut network = fake_network();
    let name = |network: &NetworkSnapshot, config: &NetworkConfig| {
        chosen(network, config).map(|adapter| adapter.info.name.clone())
    };
    config.virtual_adapters = true;
    network.adapters.swap(0, 1);
    assert_eq!(name(&network, &config).as_deref(), Some("enp34s0"));
    config.selected = Some("wlan0".into());
    assert_eq!(name(&network, &config).as_deref(), Some("enp34s0"));
    config.selected = Some("docker0".into());
    assert_eq!(name(&network, &config).as_deref(), Some("docker0"));
    config.virtual_adapters = false;
    assert_eq!(name(&network, &config).as_deref(), Some("enp34s0"));
    assert_eq!(name(&NetworkSnapshot::default(), &config), None);
}

#[test]
fn unmeasured_readings_are_not_shown_as_zero() {
    let unknown = NetworkAdapter::default();
    assert!(rows(&unknown)[1..].iter().all(|(_, value)| value == "–"));
    assert_eq!(summary(Some(&unknown))[1], "Receiving – · Sending –");
    let known = &fake_network().adapters[0];
    assert_eq!(
        summary(Some(known))[1],
        "Receiving 3.0 MiB/s · Sending 1.0 MiB/s"
    );
}

#[test]
fn the_chart_says_speeds_and_not_percentages() {
    let app = AppConfig::default();
    let network = fake_network();
    let reading = |metric| NetworkChart::reading(&network, &app, metric);
    assert_eq!(reading(NetworkMetric::Received), "3.0 MiB/s");
    assert_eq!(reading(NetworkMetric::Sent), "1.0 MiB/s");
    let axes = NetworkChart::axes(&network, &app);
    assert!(matches!(axes.values, ValueAxis::Speed { top } if top == 4 << 20));
}
