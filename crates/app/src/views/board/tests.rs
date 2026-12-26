use gpui::{
    Bounds, Entity, Modifiers, MouseButton, Pixels, Point, TestAppContext, VisualTestContext,
    point, px, size,
};
use monitor_core::{
    CpuSnapshot, DiskSnapshot, GpuMetric, GpuSnapshot, MemorySnapshot, SsdSnapshot, Timestamp,
};

use super::*;
use crate::{
    board::Reading,
    time_machine::TimeMachine,
    views::{
        RootView,
        testing::{click, fake_app, take_renders},
    },
};

/// Shows only the board, in a window where two columns fit but not three.
fn board_window(cx: &mut TestAppContext) -> (Entity<RootView>, &mut VisualTestContext) {
    cx.update(|cx| {
        AppConfig::update(cx, |app| {
            app.appearance.reduced_motion = true;
            app.layout.show_alone(Page::Expressiveness);
        });
    });
    let (root, cx) = cx.add_window_view(RootView::new);
    cx.simulate_resize(size(px(720.), px(900.)));
    cx.run_until_parked();
    (root, cx)
}

fn ids(cx: &mut VisualTestContext) -> Vec<u32> {
    cx.update(|_, cx| {
        let board = &cx.global::<AppConfig>().board;
        board.blocks().iter().map(Block::id).collect()
    })
}

fn lines(id: u32, cx: &mut VisualTestContext) -> usize {
    cx.update(|_, cx| {
        let board = &cx.global::<AppConfig>().board;
        board.block(id).unwrap().lines().len()
    })
}

fn bounds(selector: &'static str, cx: &mut VisualTestContext) -> Bounds<Pixels> {
    cx.debug_bounds(selector).expect(selector)
}

fn press(position: Point<Pixels>, cx: &mut VisualTestContext) {
    cx.simulate_mouse_down(position, MouseButton::Left, Modifiers::default());
    cx.run_until_parked();
}

fn drag(position: Point<Pixels>, cx: &mut VisualTestContext) {
    cx.simulate_mouse_move(position, MouseButton::Left, Modifiers::default());
    cx.run_until_parked();
}

fn release(position: Point<Pixels>, cx: &mut VisualTestContext) {
    cx.simulate_mouse_up(position, MouseButton::Left, Modifiers::default());
    cx.run_until_parked();
}

#[gpui::test]
fn dragging_a_title_rearranges_the_blocks(cx: &mut TestAppContext) {
    let (_hub, _engine, _wakes) = cx.update(fake_app);
    let (_root, cx) = board_window(cx);
    let places = ["tile-0", "tile-1", "tile-2", "tile-3"].map(|tile| bounds(tile, cx));
    assert_eq!(places[0].top(), places[1].top(), "two columns");
    assert_eq!(places[0].left(), places[2].left());

    let title = bounds("tile-title-0", cx).center();
    let distance = places[3].center() - places[0].center();
    press(title, cx);
    drag(title + distance / 2., cx);
    drag(title + distance, cx);
    // It follows the pointer, and the others have already made room.
    assert_eq!(bounds("tile-0", cx), places[3]);
    assert_eq!(bounds("tile-target", cx), places[3]);
    assert_eq!(bounds("tile-1", cx), places[0]);
    assert_eq!(ids(cx), [0, 1, 2, 3], "not before the end");

    release(title + distance, cx);
    assert_eq!(ids(cx), [1, 2, 3, 0]);
    assert_eq!(bounds("tile-0", cx), places[3]);
    assert!(cx.debug_bounds("tile-target").is_none());
    assert!(cx.debug_bounds("reading-picker").is_none(), "not a click");
}

#[gpui::test]
fn escape_and_a_mere_click_leave_a_block_where_it_is(cx: &mut TestAppContext) {
    let (_hub, _engine, _wakes) = cx.update(fake_app);
    let (_root, cx) = board_window(cx);
    let before = bounds("tile-0", cx);
    let title = bounds("tile-title-0", cx).center();
    let far = bounds("tile-3", cx).center();

    press(title, cx);
    drag(far, cx);
    assert_ne!(bounds("tile-0", cx), before);
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert_eq!(bounds("tile-0", cx), before);
    release(far, cx);

    press(title, cx);
    drag(title + point(px(2.), px(1.)), cx);
    assert_eq!(bounds("tile-0", cx), before);
    release(title, cx);
    assert_eq!(ids(cx), [0, 1, 2, 3]);
}

#[gpui::test]
fn a_release_that_the_window_missed_ends_the_drag(cx: &mut TestAppContext) {
    let (_hub, _engine, _wakes) = cx.update(fake_app);
    let (_root, cx) = board_window(cx);
    let title = bounds("tile-title-0", cx).center();
    let second = title + (bounds("tile-1", cx).center() - bounds("tile-0", cx).center());
    press(title, cx);
    drag(second, cx);
    cx.simulate_mouse_move(second, None, Modifiers::default());
    cx.run_until_parked();
    assert_eq!(ids(cx), [1, 0, 2, 3]);
    assert!(cx.debug_bounds("tile-target").is_none());
}

#[gpui::test]
fn dragging_a_corner_resizes_a_block(cx: &mut TestAppContext) {
    let (_hub, _engine, _wakes) = cx.update(fake_app);
    let (_root, cx) = board_window(cx);
    let before = bounds("tile-0", cx);
    let whole = bounds("tile-1", cx).right() - before.left();
    let corner = bounds("tile-corner-0", cx).center();
    let wide = corner + point(before.size.width * 0.8, px(10.));
    press(corner, cx);
    drag(wide, cx);
    assert_eq!(bounds("tile-target", cx).size.width, whole);
    release(wide, cx);
    let size = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| {
            let block = cx.global::<AppConfig>().board.block(0).unwrap();
            (block.columns(), block.rows())
        })
    };
    assert_eq!(size(cx), (2, 1));
    assert_eq!(bounds("tile-0", cx).size.width, whole);

    // With one column, only its height changes. It is wide again once there is room.
    set_columns(1, cx);
    let corner = bounds("tile-corner-0", cx).center();
    let tall = corner + point(px(0.), bounds("tile-0", cx).size.height);
    press(corner, cx);
    drag(tall, cx);
    release(tall, cx);
    assert_eq!(size(cx), (2, 2));
    set_columns(2, cx);
    assert_eq!(bounds("tile-0", cx).size.width, whole);
}

/// Sets the number of columns without the control.
fn set_columns(count: usize, cx: &mut VisualTestContext) {
    cx.update(|_, cx| AppConfig::update(cx, |app| app.board.set_columns(count)));
    cx.run_until_parked();
}

#[gpui::test]
fn the_number_of_columns_can_be_chosen(cx: &mut TestAppContext) {
    let (_hub, _engine, _wakes) = cx.update(fake_app);
    let (_root, cx) = board_window(cx);
    let columns = |cx: &mut VisualTestContext| {
        let top = bounds("tile-0", cx).top();
        let tiles = ["tile-0", "tile-1", "tile-2", "tile-3"];
        let tiles = tiles.map(|tile| bounds(tile, cx).top());
        tiles.into_iter().filter(|other| *other == top).count()
    };
    assert_eq!(columns(cx), 2);
    let control = bounds("board-columns", cx);
    // The last of four.
    let last = point(control.right() - px(12.), control.center().y);
    cx.simulate_click(last, Modifiers::default());
    cx.run_until_parked();
    let chosen = cx.update(|_, cx| cx.global::<AppConfig>().board.columns());
    assert_eq!(chosen, 4);
    assert_eq!(columns(cx), 2, "no more fit");
    cx.simulate_resize(size(px(1400.), px(900.)));
    cx.run_until_parked();
    assert_eq!(columns(cx), 4);
}

#[gpui::test]
fn blocks_are_filled_from_the_picker(cx: &mut TestAppContext) {
    let (hub, _engine, wakes) = cx.update(fake_app);
    let (_root, cx) = board_window(cx);
    let subscribed = || {
        [
            hub.subscriber_count::<CpuSnapshot>(),
            hub.subscriber_count::<MemorySnapshot>(),
            hub.subscriber_count::<GpuSnapshot>(),
            hub.subscriber_count::<DiskSnapshot>(),
            hub.subscriber_count::<SsdSnapshot>(),
        ]
        .map(|count| count > 0)
    };
    assert_eq!(subscribed(), [false; 5], "empty blocks need nothing");

    click("block-0", cx);
    assert!(cx.debug_bounds("reading-picker").is_some());
    assert_eq!(subscribed(), [true; 5], "to know what there is");
    for _ in 0..5 {
        cx.update(|_, cx| hub.deliver_next(&wakes, cx));
    }
    cx.run_until_parked();
    click("reading-CPU", cx);
    click("reading-First 3D", cx);
    assert_eq!(lines(0, cx), 2, "it stays open");
    assert!(
        cx.debug_bounds("reading-First copy").is_none(),
        "never measured"
    );
    // Of another scale.
    click("reading-CPU temperature", cx);
    assert_eq!(lines(0, cx), 1);
    click("reading-CPU", cx);
    click("reading-First 3D", cx);

    // A click on the chart only closes it.
    let corner = bounds("block-0", cx).origin + point(px(4.), px(4.));
    cx.simulate_click(corner, Modifiers::default());
    cx.run_until_parked();
    assert!(cx.debug_bounds("reading-picker").is_none());
    assert_eq!(subscribed(), [true, false, true, false, false]);
    cx.simulate_click(corner, Modifiers::default());
    cx.run_until_parked();
    assert!(cx.debug_bounds("reading-picker").is_some());
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(cx.debug_bounds("reading-picker").is_none());

    click("remove-block-0", cx);
    assert_eq!(ids(cx), [1, 2, 3]);
    assert_eq!(subscribed(), [false; 5]);
}

#[gpui::test]
fn blocks_can_be_added_and_all_removed(cx: &mut TestAppContext) {
    let (_hub, _engine, _wakes) = cx.update(fake_app);
    let (_root, cx) = board_window(cx);
    for remove in [
        "remove-block-0",
        "remove-block-1",
        "remove-block-2",
        "remove-block-3",
    ] {
        click(remove, cx);
    }
    assert!(ids(cx).is_empty());
    for _ in 0..9 {
        click("add-block", cx);
    }
    assert_eq!(ids(cx).len(), 9);
    // Added under the others, and scrolled into sight.
    let page = bounds("board-page", cx);
    assert!(bounds("tile-8", cx).bottom() <= page.bottom() + px(1.));
    assert!(bounds("tile-0", cx).top() < page.top());
}

#[gpui::test]
fn a_block_is_empty_where_nothing_was_recorded(cx: &mut TestAppContext) {
    let (hub, _engine, wakes) = cx.update(fake_app);
    let sources = cx.update(|cx| {
        AppConfig::update(cx, |app| {
            app.board.toggle(0, Reading::Cpu);
            let gone = "0000:09:00.0".to_owned();
            let metric = GpuMetric::Usage;
            app.board.toggle(1, Reading::Gpu { card: gone, metric });
        });
        cx.new(sources_of_block_0)
    });
    cx.update(|cx| hub.deliver_next(&wakes, cx));
    let latest = |cx: &mut TestAppContext| {
        sources.read_with(cx, |sources, cx| {
            sources.0.measured(&Reading::Cpu, cx)?.latest()
        })
    };
    assert_eq!(latest(cx), Some(40.));
    let machine = cx.update(|cx| TimeMachine::global(cx));
    cx.update(|cx| machine.update(cx, |machine, cx| machine.go_to(Timestamp(1), cx)));
    cx.run_until_parked();
    assert_eq!(latest(cx), None);
    cx.update(|cx| machine.update(cx, |machine, cx| machine.go_live(cx)));
}

struct Subscribed(sources::Sources);

fn sources_of_block_0(cx: &mut Context<Subscribed>) -> Subscribed {
    let block = cx.global::<AppConfig>().board.block(0).cloned();
    let mut sources = sources::Sources::default();
    sources.follow(block.as_ref(), cx);
    Subscribed(sources)
}

#[gpui::test]
fn a_new_snapshot_only_redraws_the_blocks_that_show_it(cx: &mut TestAppContext) {
    let (hub, _engine, wakes) = cx.update(fake_app);
    cx.update(|cx| AppConfig::update(cx, |app| app.board.toggle(0, Reading::Cpu)));
    let (_root, cx) = board_window(cx);
    take_renders();
    cx.update(|_, cx| hub.deliver_next(&wakes, cx));
    cx.run_until_parked();
    assert_eq!(take_renders().get("BlockChart"), Some(&1));
}

#[gpui::test]
fn it_works_in_the_narrowest_split(cx: &mut TestAppContext) {
    let (_hub, _engine, _wakes) = cx.update(fake_app);
    let (_root, cx) = board_window(cx);
    cx.update(|_, cx| {
        AppConfig::update(cx, |app| {
            app.layout.show_beside(Page::Expressiveness, Page::Cpu);
            app.layout.set_split(0.);
        });
    });
    cx.simulate_resize(size(px(800.), px(700.)));
    cx.run_until_parked();
    let page = bounds("board-page", cx);
    for part in ["tile-0", "board-columns", "add-block", "remove-block-0"] {
        let part_bounds = bounds(part, cx);
        assert!(part_bounds.left() >= page.left(), "{part}");
        assert!(part_bounds.right() <= page.right() + px(0.5), "{part}");
    }
    assert_eq!(bounds("tile-0", cx).size.width, page.size.width);
}
