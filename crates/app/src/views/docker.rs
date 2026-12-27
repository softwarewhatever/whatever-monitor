use std::{cmp::Ordering, ops::Range, rc::Rc, sync::Arc};

use gpui::{
    AnyElement, App, Context, Div, Entity, Hsla, IntoElement, Pixels, Render, SharedString, Size,
    UniformListScrollHandle, Window, div, prelude::*, px, uniform_list,
};
use monitor_core::{ContainerInfo, ContainerState, DockerSnapshot, DockerStatus, ImageInfo};
use monitor_design::{EmblemState, SortButton, TabularNumbers, Theme, TypeScaleExt, type_scale};

use super::{
    control_menu::{menu_area, with_menu},
    docker_menu::{ContainerMenu, ImageMenu, containers_of, image_name},
    page::{Heading, adaptive, compare_names, list_area, list_row, toggle, toggles},
};
use crate::{
    config::{AppConfig, ContainerColumn, DockerConfig, ImageColumn, Order},
    format,
    hub::{Hub, TopicSubscription},
    layout::Page,
};

/// All alike, as the list needs.
const ROW_HEIGHT: Pixels = px(52.);

/// The containers and images of Docker, to run and stop them. If it is not installed or does not
/// run, it says so instead.
pub struct DockerPage {
    docker: TopicSubscription<DockerSnapshot>,
    scroll: UniformListScrollHandle,
    container_menu: Entity<ContainerMenu>,
    image_menu: Entity<ImageMenu>,
}

impl DockerPage {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            docker: cx.global::<Hub>().clone().subscribe(cx),
            scroll: UniformListScrollHandle::new(),
            container_menu: cx.new(ContainerMenu::new),
            image_menu: cx.new(ImageMenu::new),
        }
    }

    fn content(&mut self, size: Size<Pixels>, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let config = cx.global::<AppConfig>().docker;
        let docker = self.docker.latest(cx);
        let running = docker.filter(|docker| docker.status == DockerStatus::Running);
        let status = self.docker.latest(cx).map(|docker| docker.status);
        let summary = match (&running, status) {
            (Some(docker), _) => summary(docker),
            (None, Some(status)) => explain(status).0.into(),
            (None, None) => "No data".into(),
        };
        let hint = status.map(|status| explain(status).1);
        let hint = hint.filter(|hint| !hint.is_empty()).map(|hint| {
            div()
                .debug_selector(|| "docker-hint".into())
                .type_style(type_scale::BODY_MEDIUM)
                .text_color(Theme::of(cx).on_surface_variant)
                .child(hint)
        });
        // Without Docker there is nothing to choose from.
        let toggles = running.is_some().then(|| {
            toggles([
                toggle("Stopped", config.stopped, |app, on| app.docker.stopped = on),
                toggle("Images", config.images, |app, on| app.docker.images = on),
                toggle("Controls", config.controls, |app, on| {
                    app.docker.controls = on;
                }),
            ])
        });

        div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                Heading {
                    page: Page::Docker,
                    state: EmblemState::of_known(running.is_some()),
                    details: vec![summary],
                    value: None,
                }
                .element(size.width, cx),
            )
            .children(toggles)
            .children(hint)
            .children(running.map(|docker| self.list(docker, config)))
            .child(self.container_menu.clone())
            .child(self.image_menu.clone())
    }

    /// Only the visible rows are built. A click on one opens its menu, if that is turned on.
    fn list(&self, docker: Arc<DockerSnapshot>, config: DockerConfig) -> Div {
        let rows: Rc<[Row]> = arrange(&docker, config).into();
        let menus = config
            .controls
            .then(|| (self.container_menu.clone(), self.image_menu.clone()));
        let area = list_area();
        let area = match menus.clone() {
            Some((containers, images)) => menu_area(menu_area(area, containers), images),
            None => area,
        };
        area.child(
            uniform_list(
                "docker",
                rows.len(),
                move |range: Range<usize>, _: &mut Window, cx: &mut App| {
                    let row = |row: &Row| match row {
                        Row::Containers => container_header(config.container_order),
                        Row::Images => image_header(config.image_order),
                        Row::Nothing(text) => list_row(nothing(text, cx), cx).into_any_element(),
                        Row::Container(container) => {
                            let row = list_row(container_row(container, cx), cx);
                            match &menus {
                                // Those of the past cannot be acted on.
                                Some((menu, _)) if container.live.is_some() => {
                                    with_menu(row, container, menu, cx).into_any_element()
                                }
                                _ => row.into_any_element(),
                            }
                        }
                        Row::Image(image) => {
                            let row = list_row(image_row(image, &docker, cx), cx);
                            match &menus {
                                Some((_, menu)) if image.live.is_some() => {
                                    with_menu(row, image, menu, cx).into_any_element()
                                }
                                _ => row.into_any_element(),
                            }
                        }
                    };
                    rows[range].iter().map(row).collect()
                },
            )
            .track_scroll(&self.scroll)
            .size_full(),
        )
    }
}

impl Render for DockerPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        adaptive(cx, Self::content)
    }
}

/// What there is to say about Docker, and what to do about it. Neither if it runs.
fn explain(status: DockerStatus) -> (&'static str, &'static str) {
    match status {
        DockerStatus::Running => ("", ""),
        DockerStatus::NotInstalled => (
            "Docker is not installed",
            "Once it is, its containers and images appear here by themselves.",
        ),
        DockerStatus::NotRunning => (
            "Docker is installed, but it is not running",
            "Start it with “systemctl start docker”, or open Docker Desktop.",
        ),
        DockerStatus::Denied => (
            "You do not have permission to use Docker",
            "Only root and the members of the group “docker” do. After joining it, log in again.",
        ),
        DockerStatus::Unreachable => (
            "Docker does not answer",
            "The page about failures says what went wrong.",
        ),
    }
}

/// "2 of 10 running · 8 images", without what could not be loaded.
fn summary(docker: &DockerSnapshot) -> SharedString {
    let containers = docker.containers.as_ref().map(|containers| {
        let up = containers.iter().filter(|it| it.state.is_up()).count();
        format!("{up} of {} running", containers.len())
    });
    let images = docker.images.as_ref();
    let images = images.map(|images| format::count(images.len() as u32, "image", "images").into());
    let parts: Vec<String> = [containers, images].into_iter().flatten().collect();
    match parts.is_empty() {
        true => "No data".into(),
        false => parts.join(" · ").into(),
    }
}

/// One line of the list.
#[derive(Debug, Clone, PartialEq)]
enum Row {
    /// The titles of the columns.
    Containers,
    Container(ContainerInfo),
    Images,
    Image(ImageInfo),
    /// Why there is none of what is above.
    Nothing(&'static str),
}

const NOT_LOADED: &str = "They could not be loaded";

fn arrange(docker: &DockerSnapshot, config: DockerConfig) -> Vec<Row> {
    let mut rows = vec![Row::Containers];
    match &docker.containers {
        None => rows.push(Row::Nothing(NOT_LOADED)),
        Some(all) if all.is_empty() => rows.push(Row::Nothing("There are none")),
        Some(all) => {
            let shown = all.iter().filter(|it| config.stopped || it.state.is_up());
            let mut shown: Vec<_> = shown.cloned().collect();
            shown.sort_by(|a, b| compare_containers(a, b, config.container_order));
            if shown.is_empty() {
                rows.push(Row::Nothing("None is running"));
            }
            rows.extend(shown.into_iter().map(Row::Container));
        }
    }
    if !config.images {
        return rows;
    }
    rows.push(Row::Images);
    match &docker.images {
        None => rows.push(Row::Nothing(NOT_LOADED)),
        Some(all) if all.is_empty() => rows.push(Row::Nothing("There are none")),
        Some(all) => {
            let mut all = all.clone();
            all.sort_by(|a, b| compare_images(a, b, config.image_order));
            rows.extend(all.into_iter().map(Row::Image));
        }
    }
    rows
}

fn compare_containers(
    a: &ContainerInfo,
    b: &ContainerInfo,
    order: Order<ContainerColumn>,
) -> Ordering {
    let names = || compare_names(&a.name, &b.name).then_with(|| a.id.cmp(&b.id));
    match order.by {
        ContainerColumn::Name => order.directed(names()),
        // Those that do not run use nothing, so they go last.
        ContainerColumn::Cpu => order.measured(a.cpu, b.cpu, f32::total_cmp),
        ContainerColumn::Memory => order.measured(a.memory, b.memory, u64::cmp),
    }
    // While nothing is measured yet, those that run go first already.
    .then_with(|| b.state.is_up().cmp(&a.state.is_up()))
    .then_with(names)
}

fn compare_images(a: &ImageInfo, b: &ImageInfo, order: Order<ImageColumn>) -> Ordering {
    // Those without a name go after the others.
    let names = || {
        let name = |image: &ImageInfo| (image.tags.is_empty(), image_name(image));
        let ((a_unnamed, a_name), (b_unnamed, b_name)) = (name(a), name(b));
        a_unnamed
            .cmp(&b_unnamed)
            .then_with(|| order_names(order, &a_name, &b_name))
            .then_with(|| a.id.cmp(&b.id))
    };
    match order.by {
        ImageColumn::Name => names(),
        ImageColumn::Size => order.directed(a.size.cmp(&b.size)).then_with(names),
    }
}

fn order_names(order: Order<ImageColumn>, a: &str, b: &str) -> Ordering {
    let names = compare_names(a, b);
    match order.by {
        ImageColumn::Name => order.directed(names),
        ImageColumn::Size => names,
    }
}

const CPU: Pixels = px(64.);
const MEMORY: Pixels = px(84.);

/// Lays out the titles, every container and every image alike.
fn columns([name, cpu, memory]: [AnyElement; 3]) -> Div {
    let number =
        |width: Pixels, cell: AnyElement| div().flex_none().w(width).text_right().child(cell);
    div()
        .w_full()
        .h(ROW_HEIGHT)
        .flex()
        .items_center()
        .gap_3()
        .child(div().flex_1().min_w_0().child(name))
        .child(number(CPU, cpu))
        .child(number(MEMORY, memory))
}

fn container_header(order: Order<ContainerColumn>) -> AnyElement {
    let title = |label: &'static str, column: ContainerColumn| {
        SortButton::new(label, label)
            .descending(order.descending_by(column))
            .on_click(move |_, _, cx| {
                AppConfig::update(cx, |app| app.docker.container_order.choose(column));
            })
    };
    header([
        title("Containers", ContainerColumn::Name).into_any_element(),
        title("CPU", ContainerColumn::Cpu)
            .align_end()
            .into_any_element(),
        title("Memory", ContainerColumn::Memory)
            .align_end()
            .into_any_element(),
    ])
}

fn image_header(order: Order<ImageColumn>) -> AnyElement {
    let title = |label: &'static str, column: ImageColumn| {
        SortButton::new(label, label)
            .descending(order.descending_by(column))
            .on_click(move |_, _, cx| {
                AppConfig::update(cx, |app| app.docker.image_order.choose(column));
            })
    };
    header([
        title("Images", ImageColumn::Name).into_any_element(),
        div().into_any_element(),
        title("Size", ImageColumn::Size)
            .align_end()
            .into_any_element(),
    ])
}

fn header(titles: [AnyElement; 3]) -> AnyElement {
    // As far from the sides as a `list_row`.
    let row = columns(titles).px_3().type_style(type_scale::LABEL_MEDIUM);
    row.into_any_element()
}

/// The name, over a line that describes it.
fn name_cell(name: SharedString, details: SharedString, cx: &App) -> AnyElement {
    div()
        .child(div().truncate().child(name))
        .child(
            div()
                .truncate()
                .type_style(type_scale::BODY_SMALL)
                .text_color(Theme::of(cx).on_surface_variant)
                .child(details),
        )
        .into_any_element()
}

fn container_row(container: &ContainerInfo, cx: &App) -> Div {
    let name = SharedString::from(&*container.name);
    let details = format!("{} · {}", container.status, container.image);
    let selector = name.clone();
    let name = div()
        .flex()
        .items_center()
        .gap_3()
        .child(
            div()
                .flex_none()
                .size_2()
                .rounded_full()
                .bg(state_color(container.state, cx)),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(name_cell(name, details.into(), cx)),
        );
    columns([
        name.into_any_element(),
        format::percent(container.cpu, 1).into_any_element(),
        format::or_dash(container.memory.map(format::bytes)).into_any_element(),
    ])
    .debug_selector(|| format!("container-{selector}"))
    .type_style(type_scale::BODY_MEDIUM)
    .tabular_numbers()
    .when(!container.state.is_up(), |row| {
        row.text_color(Theme::of(cx).on_surface_variant)
    })
}

fn state_color(state: ContainerState, cx: &App) -> Hsla {
    let scheme = Theme::of(cx);
    match state {
        ContainerState::Running => scheme.primary,
        ContainerState::Paused | ContainerState::Restarting => scheme.tertiary,
        ContainerState::Dead => scheme.error,
        ContainerState::Created
        | ContainerState::Exited
        | ContainerState::Removing
        | ContainerState::Other => scheme.outline_variant,
    }
}

fn image_row(image: &ImageInfo, docker: &DockerSnapshot, cx: &App) -> Div {
    let id = image.id.clone();
    let users = containers_of(image, docker).count() as u32;
    let used = match (&docker.containers, users) {
        // That is not known.
        (None, _) => None,
        (Some(_), 0) => Some("Not used".into()),
        (Some(_), users) => Some(format!(
            "Used by {}",
            format::count(users, "container", "containers")
        )),
    };
    let others = image.tags.iter().skip(1).map(|tag| tag.to_string());
    let details: Vec<String> = used.into_iter().chain(others).collect();
    columns([
        name_cell(image_name(image), details.join(" · ").into(), cx),
        div().into_any_element(),
        format::bytes(image.size).into_any_element(),
    ])
    .debug_selector(|| format!("image-{id}"))
    .type_style(type_scale::BODY_MEDIUM)
    .tabular_numbers()
}

fn nothing(text: &'static str, cx: &App) -> Div {
    div()
        .debug_selector(|| "docker-nothing".into())
        .w_full()
        .h(ROW_HEIGHT)
        .flex()
        .items_center()
        .child(text)
        .type_style(type_scale::BODY_MEDIUM)
        .text_color(Theme::of(cx).on_surface_variant)
}

#[cfg(test)]
mod tests {
    use gpui::{Modifiers, TestAppContext, VisualTestContext, size};
    use monitor_core::Timestamp;
    use monitor_history::{Limits, Recorder};

    use super::*;
    use crate::{
        backend::LocalBackend,
        hub::testing::Fixed,
        time_machine::TimeMachine,
        views::{
            RootView,
            testing::{click, fake_app, fake_docker},
        },
    };

    fn names(docker: &DockerSnapshot, config: DockerConfig) -> Vec<String> {
        let name = |row: Row| match row {
            Row::Containers => "containers:".into(),
            Row::Container(container) => container.name.to_string(),
            Row::Images => "images:".into(),
            Row::Image(image) => image_name(&image).to_string(),
            Row::Nothing(text) => text.to_owned(),
        };
        arrange(docker, config).into_iter().map(name).collect()
    }

    #[test]
    fn lists_what_is_wanted_in_the_order_chosen() {
        let docker = fake_docker();
        let mut config = AppConfig::default().docker;
        assert_eq!(
            names(&docker, config),
            [
                "containers:",
                "Busy",
                "asleep",
                "old",
                "images:",
                "test/used:1",
                "unused"
            ]
        );
        config.images = false;
        for (by, descending, expected) in [
            // The one that does not run is always last.
            (ContainerColumn::Cpu, false, ["asleep", "Busy", "old"]),
            (ContainerColumn::Memory, true, ["asleep", "Busy", "old"]),
            (ContainerColumn::Memory, false, ["Busy", "asleep", "old"]),
            (ContainerColumn::Name, false, ["asleep", "Busy", "old"]),
            (ContainerColumn::Name, true, ["old", "Busy", "asleep"]),
        ] {
            config.container_order = Order { by, descending };
            assert_eq!(names(&docker, config)[1..], expected, "{by:?} {descending}");
        }
        config.stopped = false;
        assert_eq!(names(&docker, config), ["containers:", "Busy", "asleep"]);

        config.images = true;
        for (by, descending, expected) in [
            (ImageColumn::Size, true, ["unused", "test/used:1"]),
            (ImageColumn::Size, false, ["test/used:1", "unused"]),
            // The one without a name is always last.
            (ImageColumn::Name, true, ["test/used:1", "unused"]),
        ] {
            config.image_order = Order { by, descending };
            assert_eq!(names(&docker, config)[4..], expected, "{by:?} {descending}");
        }
    }

    #[test]
    fn nothing_is_not_the_same_as_not_loaded() {
        let mut config = AppConfig::default().docker;
        let mut docker = fake_docker();
        assert_eq!(summary(&docker), "2 of 3 running · 2 images");
        docker.images = None;
        assert_eq!(summary(&docker), "2 of 3 running");
        docker.containers = Some(Vec::new());
        assert_eq!(
            names(&docker, config),
            ["containers:", "There are none", "images:", NOT_LOADED]
        );
        docker.containers = None;
        assert_eq!(summary(&docker), "No data");
        docker = fake_docker();
        docker.containers.as_mut().unwrap().truncate(1);
        config.stopped = false;
        assert_eq!(names(&docker, config)[1], "None is running");
    }

    /// The page alone, with its snapshot.
    fn open(cx: &mut TestAppContext) -> (&mut VisualTestContext, impl Sized) {
        let (hub, engine, wakes) = cx.update(fake_app);
        cx.update(|cx| {
            AppConfig::update(cx, |app| {
                app.layout.show_alone(Page::Docker);
                app.appearance.reduced_motion = true;
            });
        });
        let (_root, cx) = cx.add_window_view(RootView::new);
        cx.update(|_, cx| hub.deliver_next(&wakes, cx));
        cx.run_until_parked();
        (cx, (engine, wakes))
    }

    fn shows(selector: &'static str, cx: &mut VisualTestContext) -> bool {
        cx.debug_bounds(selector).is_some()
    }

    #[gpui::test]
    fn a_click_offers_to_run_and_stop(cx: &mut TestAppContext) {
        let (cx, _app) = open(cx);
        click("container-Busy", cx);
        assert!(shows("container-menu-Stop", cx) && !shows("container-menu-Start", cx));
        // It takes a second click. Leaving it would take back the first one.
        let stop = cx.debug_bounds("container-menu-Stop").unwrap().center();
        cx.simulate_mouse_move(stop, None, Modifiers::default());
        click("container-menu-Stop", cx);
        assert!(shows("container-menu-Stop", cx));
        cx.simulate_keystrokes("escape");
        assert!(!shows("container-menu-Stop", cx));

        click("container-old", cx);
        assert!(shows("container-menu-Start", cx) && !shows("container-menu-Stop", cx));
        cx.simulate_keystrokes("escape");
        click("image-unused", cx);
        assert!(shows("image-menu-Run", cx) && !shows("image-menu-Stop 2 containers", cx));
        cx.simulate_keystrokes("escape");
        click("image-used", cx);
        assert!(shows("image-menu-Stop 2 containers", cx));

        // Going to the past closes it.
        cx.update(|_, cx| {
            let machine = TimeMachine::global(cx);
            machine.update(cx, |machine, cx| machine.go_to(Timestamp::now(), cx));
        });
        cx.run_until_parked();
        assert!(!shows("image-menu-Run", cx));
        assert!(!shows("container-Busy", cx), "nothing was recorded then");
    }

    #[gpui::test]
    fn the_toggles_change_what_is_shown(cx: &mut TestAppContext) {
        let (cx, _app) = open(cx);
        assert!(shows("container-old", cx) && shows("image-used", cx));
        click("toggle-Stopped", cx);
        assert!(!shows("container-old", cx) && shows("container-Busy", cx));
        click("toggle-Images", cx);
        assert!(!shows("image-used", cx) && !shows("sort-Images", cx));
        click("toggle-Controls", cx);
        click("container-Busy", cx);
        assert!(!shows("container-menu-Stop", cx));
    }

    #[gpui::test]
    fn fits_next_to_another_page(cx: &mut TestAppContext) {
        let (cx, _app) = open(cx);
        cx.simulate_resize(size(px(390.), px(800.)));
        cx.run_until_parked();
        let row = cx.debug_bounds("container-Busy").unwrap();
        assert!(row.right() <= px(390.), "{row:?}");
        assert_eq!(row.size.height, ROW_HEIGHT);
    }

    /// The page alone, as an entity of its own, with Docker in the given state.
    #[gpui::test]
    fn says_so_when_there_is_no_docker_to_show(cx: &mut TestAppContext) {
        for status in [
            DockerStatus::NotInstalled,
            DockerStatus::NotRunning,
            DockerStatus::Denied,
            DockerStatus::Unreachable,
        ] {
            assert!(!explain(status).0.is_empty());
            let _app = cx.update(fake_app);
            let dir = tempfile::tempdir().unwrap();
            let recorder = Recorder::open(dir.path().into(), Limits::default());
            let mut builder = LocalBackend::builder(recorder);
            builder.register(Fixed(DockerSnapshot {
                status,
                containers: None,
                images: None,
            }));
            let (backend, events) = builder.build();
            let hub = cx.update(|cx| {
                let hub = Hub::new(backend, cx);
                cx.set_global(hub.clone());
                hub
            });
            let (_page, cx) = cx.add_window_view(|_, cx| DockerPage::new(cx));
            cx.run_until_parked();
            assert!(!shows("docker-hint", cx), "nothing is known yet");
            cx.update(|_, cx| hub.deliver_next(&events, cx));
            cx.run_until_parked();
            assert!(shows("docker-hint", cx), "{status:?}");
            assert!(!shows("toggle-Images", cx) && !shows("sort-Containers", cx));
        }
    }
}
