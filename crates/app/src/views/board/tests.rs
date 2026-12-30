use gpui::{
    Bounds, Entity, Modifiers, MouseButton, Pixels, Point, TestAppContext, VisualTestContext,
    point, px, size,
};
use monitor_core::{
    CpuSnapshot, DiskSnapshot, ExternalSourcesSnapshot, GpuMetric, GpuSnapshot, MemorySnapshot,
    SsdSnapshot, Timestamp,
};

use super::*;
use crate::{
    board::{Line, Reading},
    config::LOCAL_SERVER_ID,
    hub::Hub,
    time_machine::TimeMachine,
    views::{
        RootView,
        testing::{click, fake_app, fake_gpus, fake_sources, fake_sources_down, take_renders},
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
            hub.subscriber_count::<ExternalSourcesSnapshot>(),
        ]
        .map(|count| count > 0)
    };
    assert_eq!(subscribed(), [false; 6], "empty blocks need nothing");

    click("block-0", cx);
    assert!(cx.debug_bounds("reading-picker").is_some());
    assert_eq!(subscribed(), [true; 6], "to know what there is");
    for _ in 0..6 {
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
    click("kind-Temperature", cx);
    click("reading-CPU temperature", cx);
    assert_eq!(lines(0, cx), 3);
    click("kind-Temperature", cx);
    click("kind-Power", cx);
    assert!(cx.debug_bounds("reading-Memory power").is_some());
    assert!(cx.debug_bounds("reading-First power").is_some());
    click("reading-CPU power", cx);
    assert_eq!(lines(0, cx), 4, "a third unit");
    click("style-Bars", cx);
    let style = cx.update(|_, cx| cx.global::<AppConfig>().board.blocks()[0].style());
    assert_eq!(style, monitor_design::ChartStyle::Bars);

    // A click on the chart only closes it.
    let corner = bounds("block-0", cx).origin + point(px(4.), px(4.));
    cx.simulate_click(corner, Modifiers::default());
    cx.run_until_parked();
    assert!(cx.debug_bounds("reading-picker").is_none());
    assert_eq!(subscribed(), [true, false, true, false, false, false]);
    cx.simulate_click(corner, Modifiers::default());
    cx.run_until_parked();
    assert!(cx.debug_bounds("reading-picker").is_some());
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(cx.debug_bounds("reading-picker").is_none());

    click("remove-block-0", cx);
    assert_eq!(ids(cx), [1, 2, 3]);
    assert_eq!(subscribed(), [false; 6]);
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
            app.board.toggle(0, LOCAL_SERVER_ID, Reading::Cpu);
            let gone = "0000:09:00.0".to_owned();
            let metric = GpuMetric::Usage;
            app.board
                .toggle(1, LOCAL_SERVER_ID, Reading::Gpu { card: gone, metric });
        });
        cx.new(sources_of_block_0)
    });
    cx.update(|cx| hub.deliver_next(&wakes, cx));
    let latest = |cx: &mut TestAppContext| {
        sources.read_with(cx, |sources, cx| {
            sources
                .0
                .measured(&line(LOCAL_SERVER_ID, Reading::Cpu), cx)?
                .latest()
        })
    };
    assert_eq!(latest(cx), Some(40.));
    let machine = cx.update(|cx| TimeMachine::global(cx));
    cx.update(|cx| machine.update(cx, |machine, cx| machine.go_to(Timestamp(1), cx)));
    cx.run_until_parked();
    assert_eq!(latest(cx), None);
    cx.update(|cx| machine.update(cx, |machine, cx| machine.go_live(cx)));
}

fn line(machine: &str, reading: Reading) -> Line {
    Line {
        machine: machine.into(),
        reading,
        color: 0,
    }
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
    cx.update(|cx| AppConfig::update(cx, |app| app.board.toggle(0, LOCAL_SERVER_ID, Reading::Cpu)));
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

#[gpui::test]
fn metrics_of_a_source_are_charted_like_any_other(cx: &mut TestAppContext) {
    let (hub, _engine, _wakes) = cx.update(fake_app);
    let (_root, cx) = board_window(cx);
    cx.update(|_, cx| hub.set_live(false, cx));
    let show = |snapshot, cx: &mut VisualTestContext| {
        cx.update(|_, cx| hub.show_one(snapshot, cx));
        cx.run_until_parked();
    };
    click("block-0", cx);
    show(fake_sources(), cx);
    click("reading-API · DB Pool Connections · Active", cx);
    click("reading-API · DB Pool Connections · Idle", cx);
    assert_eq!(lines(0, cx), 2);
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    cx.update(|_, cx| hub.set_live(true, cx));
    assert_eq!(hub.subscriber_count::<ExternalSourcesSnapshot>(), 1);
    assert_eq!(hub.subscriber_count::<CpuSnapshot>(), 0);
    cx.update(|_, cx| hub.set_live(false, cx));
    // The live one may have come meanwhile.
    show(fake_sources(), cx);

    let sources = cx.update(|_, cx| cx.new(sources_of_block_0));
    let shown = |cx: &mut VisualTestContext| {
        sources.read_with(cx, |sources, cx| {
            let block = cx.global::<AppConfig>().board.block(0).unwrap();
            let names = sources.0.names(block, cx);
            let idle = &block.lines()[1];
            let line = sources.0.measured(idle, cx);
            (names, sources.0.latest(idle, cx), line.is_some())
        })
    };
    let names = vec!["Active".into(), "Idle".into()];
    assert_eq!(shown(cx), (names.clone(), "5".into(), true));
    // Its line stays, but what it was is not what it is.
    show(fake_sources_down(), cx);
    assert_eq!(shown(cx), (names.clone(), "–".into(), true));
    // It was removed.
    show(ExternalSourcesSnapshot::default(), cx);
    assert_eq!(shown(cx), (names, "–".into(), false));
    assert_eq!(lines(0, cx), 2, "it may come back");
    drop(sources);

    // Something else can take the place of it.
    cx.update(|_, cx| {
        AppConfig::update(cx, |app| {
            app.board.toggle(0, LOCAL_SERVER_ID, Reading::Cpu);
            let sources = app.board.blocks()[0].lines()[..2].to_vec();
            for line in sources {
                app.board.toggle(0, LOCAL_SERVER_ID, line.reading);
            }
        });
    });
    cx.run_until_parked();
    assert_eq!(lines(0, cx), 1);
    cx.update(|_, cx| hub.set_live(true, cx));
    assert_eq!(hub.subscriber_count::<ExternalSourcesSnapshot>(), 0);
    assert_eq!(hub.subscriber_count::<CpuSnapshot>(), 1);
}

#[gpui::test]
fn the_picker_finds_what_is_typed(cx: &mut TestAppContext) {
    let (hub, _engine, _wakes) = cx.update(fake_app);
    let (_root, cx) = board_window(cx);
    click("block-0", cx);
    cx.update(|_, cx| {
        hub.set_live(false, cx);
        hub.show_one(fake_sources(), cx);
        hub.show_one(fake_gpus(), cx);
    });
    cx.run_until_parked();
    let is_offered = |cx: &mut VisualTestContext, name| cx.debug_bounds(name).is_some();
    const REDIS: &str = "reading-API · Dependencies · Redis";
    const IDLE: &str = "reading-API · DB Pool Connections · Idle";
    const DECODE: &str = "reading-First video decode";
    assert!(
        [REDIS, IDLE, DECODE]
            .iter()
            .all(|name| is_offered(cx, name))
    );

    // By any of its words, and by the real name of the metric.
    for query in ["redis", "API red", "DEPENDENCY_UP redis", "status redis"] {
        cx.simulate_input(query);
        cx.run_until_parked();
        assert!(is_offered(cx, REDIS), "{query}");
        assert!(!is_offered(cx, IDLE) && !is_offered(cx, DECODE), "{query}");
        click("reading-picker", cx);
        cx.simulate_keystrokes("ctrl-a backspace");
        // The click may have been on something.
        cx.update(|_, cx| AppConfig::update(cx, |app| app.board = Board::default()));
        cx.run_until_parked();
    }
    cx.simulate_input("nonsense");
    cx.run_until_parked();
    assert!(is_offered(cx, "nothing-found"));
}

#[gpui::test]
fn the_picker_can_show_one_kind_and_adds_the_first_with_enter(cx: &mut TestAppContext) {
    let (hub, _engine, _wakes) = cx.update(fake_app);
    let (_root, cx) = board_window(cx);
    click("block-0", cx);
    cx.update(|_, cx| {
        hub.set_live(false, cx);
        hub.show_one(fake_sources(), cx);
        hub.show_one(fake_gpus(), cx);
    });
    cx.run_until_parked();
    cx.simulate_keystrokes("enter");
    assert_eq!(lines(0, cx), 0, "nothing was looked for");
    click("kind-Up or down", cx);
    assert!(cx.debug_bounds("reading-First 3D").is_none());
    click("reading-API · Dependencies · Postgres", cx);
    click("reading-API · Dependencies · Redis", cx);
    assert_eq!(lines(0, cx), 2);
    // What it shows can be removed whatever is being looked for.
    click("kind-Temperature", cx);
    assert!(
        cx.debug_bounds("reading-API · Dependencies · Redis")
            .is_none()
    );
    click("shown-API · Dependencies · Redis", cx);
    assert_eq!(lines(0, cx), 1);
    click("kind-Temperature", cx);
    assert!(cx.debug_bounds("reading-First 3D").is_some());
}

/// Adds a server to those the board can show, without looking at it. Its hub is as if there were a
/// connection.
fn add_server(name: &str, cx: &mut VisualTestContext) -> (String, Hub) {
    let id = cx.update(|_, cx| {
        let mut id = String::new();
        AppConfig::update(cx, |app| {
            app.servers.keep_connected = true;
            id = app.servers.add(name.into(), format!("{name}@test"));
            app.servers.selected = LOCAL_SERVER_ID.into();
        });
        id
    });
    cx.run_until_parked();
    let hub = cx.update(|_, cx| {
        let manager = ServerManager::global(cx).read(cx);
        let hub = manager.hub(&id).unwrap().clone();
        hub.set_connection(ConnectionState::Connected, cx);
        hub
    });
    cx.run_until_parked();
    (id, hub)
}

fn show_on<T: monitor_core::Recordable>(hub: &Hub, snapshot: T, cx: &mut VisualTestContext) {
    cx.update(|_, cx| {
        hub.set_live(false, cx);
        hub.show_one(snapshot, cx);
    });
    cx.run_until_parked();
}

#[gpui::test]
fn one_block_can_combine_machines(cx: &mut TestAppContext) {
    let (hub, _engine, _wakes) = cx.update(fake_app);
    let (_root, cx) = board_window(cx);
    let (id, remote) = add_server("Prod", cx);
    click("block-0", cx);
    show_on(&hub, fake_gpus(), cx);
    show_on(&remote, fake_gpus(), cx);
    assert!(cx.debug_bounds("reading-First 3D").is_some());
    const REMOTE: &str = "reading-remote-1-First 3D";
    assert!(
        cx.debug_bounds(REMOTE).is_none(),
        "only one machine is unfolded"
    );
    click("reading-First 3D", cx);
    click("machine-local", cx);
    assert!(cx.debug_bounds("reading-First 3D").is_none());
    click("machine-remote-1", cx);
    click(REMOTE, cx);
    // Found by the name of its machine.
    cx.simulate_input("prod usage");
    cx.run_until_parked();
    assert!(cx.debug_bounds("reading-remote-1-First usage").is_some());
    assert!(cx.debug_bounds("reading-First usage").is_none());
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(cx.debug_bounds("reading-picker").is_none());

    let sources = cx.update(|_, cx| cx.new(sources_of_block_0));
    let shown = |cx: &mut VisualTestContext| {
        sources.read_with(cx, |sources, cx| {
            let block = cx.global::<AppConfig>().board.block(0).unwrap();
            let latest = |line| sources.0.latest(line, cx).to_string();
            let tracks = block.lines().iter();
            let tracks: Vec<_> = tracks
                .map(|line| sources.0.measured(line, cx).unwrap().track)
                .collect();
            assert_ne!(tracks[0], tracks[1], "their samples do not come together");
            let latest: Vec<_> = block.lines().iter().map(latest).collect();
            (sources.0.names(block, cx), latest)
        })
    };
    let names = vec!["My PC · First 3D".into(), "Prod · First 3D".into()];
    let latest = |first: &str, second: &str| vec![first.to_owned(), second.to_owned()];
    assert_eq!(shown(cx), (names.clone(), latest("40%", "40%")));
    // What it was when the connection was lost is not what it is.
    cx.update(|_, cx| {
        remote.set_connection(ConnectionState::Reconnecting("lost".into()), cx);
    });
    cx.run_until_parked();
    assert_eq!(shown(cx), (names, latest("40%", "–")));

    cx.update(|_, cx| AppConfig::update(cx, |app| app.remove_server(&id)));
    cx.run_until_parked();
    assert_eq!(lines(0, cx), 1);
}

#[gpui::test]
fn the_board_stays_whichever_machine_is_selected(cx: &mut TestAppContext) {
    let (_hub, _engine, _wakes) = cx.update(fake_app);
    let (root, cx) = board_window(cx);
    let (id, _remote) = add_server("Prod", cx);
    let board = |cx: &mut VisualTestContext| {
        let workspace = root.read_with(cx, |root, _| root.workspace.clone());
        workspace.read_with(cx, |it, _| {
            it.view(Page::Expressiveness).map(|view| view.entity_id())
        })
    };
    let before = board(cx);
    assert!(before.is_some());
    let select = |id: &str, page, cx: &mut VisualTestContext| {
        cx.update(|_, cx| {
            AppConfig::update(cx, |app| {
                app.servers.selected = id.to_owned();
                app.layout.show_alone(page);
            });
        });
        cx.run_until_parked();
    };
    select(&id, Page::Expressiveness, cx);
    assert_eq!(board(cx), before);

    // It is not a page of any machine, so it leaves the selected one alone.
    select(&id, Page::Cpu, cx);
    click("destination-Expressive", cx);
    assert!(board(cx).is_some());
    let selected = cx.update(|_, cx| cx.global::<AppConfig>().servers.selected.clone());
    assert_eq!(selected, id);
}

#[gpui::test]
fn what_is_down_looks_bad(cx: &mut TestAppContext) {
    let (hub, _engine, _wakes) = cx.update(fake_app);
    let (_root, cx) = board_window(cx);
    let mut snapshot = fake_sources();
    let metrics = &mut snapshot.sources[0].metrics;
    metrics[1].value = Some(0.);
    metrics[1].history = [Some(1.), Some(0.)].into();
    let readings: Vec<_> = metrics[..2]
        .iter()
        .map(|metric| Reading::Source {
            source: "api".into(),
            metric: metric.name.clone(),
            labels: metric.labels.clone(),
            rate: false,
        })
        .collect();
    cx.update(|_, cx| {
        AppConfig::update(cx, |app| {
            for reading in readings {
                app.board.toggle(0, LOCAL_SERVER_ID, reading);
            }
        });
    });
    cx.run_until_parked();
    show_on(&hub, snapshot, cx);
    let (up, down) = ("status-up-Postgres", "status-down-Redis");
    let block = bounds("block-0", cx);
    for tile in [up, down] {
        let tile = bounds(tile, cx);
        assert!(tile.bottom() <= block.bottom() && tile.right() <= block.right());
    }
    // Next to another machine, it is still called by its own name first.
    let (id, _remote) = add_server("Prod", cx);
    let remote = Reading::Source {
        source: "api".into(),
        metric: "elsewhere_up".into(),
        labels: Vec::new(),
        rate: false,
    };
    cx.update(|_, cx| AppConfig::update(cx, |app| app.board.toggle(0, &id, remote)));
    cx.run_until_parked();
    let names = cx.update(|_, cx| {
        let mut sources = super::sources::Sources::default();
        let block = cx.global::<AppConfig>().board.block(0).unwrap().clone();
        cx.new(|cx| {
            sources.follow(Some(&block), cx);
            sources.names_apart(&block, cx)
        })
    });
    names.read_with(cx, |names, _| {
        assert_eq!(names.len(), 3);
        assert!(names[1].0.starts_with("My PC") && names[1].1.ends_with("Redis"));
        assert!(names[2].0.starts_with("Prod") && !names[2].1.contains("Prod"));
    });
    cx.update(|_, cx| AppConfig::update(cx, |app| app.remove_server(&id)));
    cx.run_until_parked();
    // Nobody knows while the source itself does not answer.
    show_on(&hub, fake_sources_down(), cx);
    assert!(cx.debug_bounds("status-unknown-Redis").is_some());
    assert!(cx.debug_bounds(down).is_none());
}

#[gpui::test]
fn the_picker_reaches_servers_that_are_not_kept_connected(cx: &mut TestAppContext) {
    let (_hub, _engine, _wakes) = cx.update(fake_app);
    let (_root, cx) = board_window(cx);
    let (id, _) = add_server("Prod", cx);
    cx.update(|_, cx| AppConfig::update(cx, |app| app.servers.keep_connected = false));
    cx.run_until_parked();
    let is_within_reach = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| ServerManager::global(cx).read(cx).hub(&id).is_some())
    };
    assert!(!is_within_reach(cx));
    click("block-0", cx);
    assert!(is_within_reach(cx));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(!is_within_reach(cx));

    // What the board shows needs its machine, but only while it is shown.
    cx.update(|_, cx| AppConfig::update(cx, |app| app.board.toggle(0, &id, Reading::Cpu)));
    cx.run_until_parked();
    assert!(is_within_reach(cx));
    click("destination-CPU", cx);
    assert!(!is_within_reach(cx));
}
