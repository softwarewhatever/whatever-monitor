//! What can be done to a container, and to an image.

use std::sync::Arc;

use gpui::{ElementId, SharedString};
use monitor_core::{ContainerInfo, ContainerState, DockerSnapshot, ImageInfo};
use monitor_linux::{resume_container, run_image, start_container, stop_containers};

use super::control_menu::{Command, ControlMenu, Controlled, Look};
use crate::{config::AppConfig, format};

pub type ContainerMenu = ControlMenu<ContainerInfo>;
pub type ImageMenu = ControlMenu<ImageInfo>;

impl Controlled for ContainerInfo {
    type List = DockerSnapshot;
    /// All of its ID.
    type Key = Arc<str>;
    const KIND: &'static str = "container";
    const ENDED: (&'static str, &'static str) = ("Nothing to do", "Docker is removing it");

    fn is_enabled(config: &AppConfig) -> bool {
        config.docker.controls
    }

    fn all(docker: &DockerSnapshot) -> &[Self] {
        docker.containers.as_deref().unwrap_or_default()
    }

    fn key(&self) -> Option<Arc<str>> {
        self.live.as_ref().map(|live| live.id.clone())
    }

    fn element_id(&self) -> ElementId {
        SharedString::from(format!("container-{}", self.id)).into()
    }

    fn name(&self) -> SharedString {
        SharedString::from(&*self.name)
    }

    fn summary(&self) -> SharedString {
        SharedString::from(&*self.status)
    }

    fn commands(&self, _: &DockerSnapshot) -> Vec<Command> {
        let Some(id) = self.key() else {
            return Vec::new();
        };
        let start = || {
            let id = id.clone();
            Command {
                look: Look::Play,
                verb: "start",
                parts: CONTAINERS,
                label: "Start".into(),
                explanation: "Runs it again as it was",
                confirms: false,
                starts_group: false,
                work: Arc::new(move || start_container(&id)),
            }
        };
        let resume = || {
            let id = id.clone();
            Command {
                look: Look::Play,
                verb: "resume",
                parts: CONTAINERS,
                label: "Resume".into(),
                explanation: "Lets it continue",
                confirms: false,
                starts_group: false,
                work: Arc::new(move || resume_container(&id)),
            }
        };
        let stop = || stop("Stop".into(), "Asks it to end", vec![id.clone()]);
        match self.state {
            ContainerState::Created | ContainerState::Exited => vec![start()],
            ContainerState::Running | ContainerState::Restarting => vec![stop()],
            ContainerState::Paused => vec![resume(), stop()],
            ContainerState::Removing | ContainerState::Dead | ContainerState::Other => Vec::new(),
        }
    }
}

impl Controlled for ImageInfo {
    type List = DockerSnapshot;
    /// Its ID.
    type Key = Arc<str>;
    const KIND: &'static str = "image";

    fn is_enabled(config: &AppConfig) -> bool {
        config.docker.controls
    }

    fn all(docker: &DockerSnapshot) -> &[Self] {
        docker.images.as_deref().unwrap_or_default()
    }

    fn key(&self) -> Option<Arc<str>> {
        self.live.as_ref().map(|_| self.id.clone())
    }

    fn element_id(&self) -> ElementId {
        SharedString::from(format!("image-{}", self.id)).into()
    }

    fn name(&self) -> SharedString {
        image_name(self)
    }

    fn summary(&self) -> SharedString {
        format::bytes(self.size)
    }

    fn commands(&self, docker: &DockerSnapshot) -> Vec<Command> {
        let Some(live) = self.live.as_ref() else {
            return Vec::new();
        };
        let reference = live.reference.clone();
        let run = Command {
            look: Look::Play,
            verb: "run",
            parts: CONTAINERS,
            label: "Run".into(),
            explanation: "In a new container, with its defaults",
            confirms: false,
            starts_group: false,
            work: Arc::new(move || run_image(&reference)),
        };
        let up = containers_of(self, docker).filter(|container| container.state.is_up());
        let up: Vec<_> = up.filter_map(Controlled::key).collect();
        let stop = (!up.is_empty()).then(|| {
            let label = format!(
                "Stop {}",
                format::count(up.len() as u32, "container", CONTAINERS)
            );
            stop(label.into(), "Asks all that run it to end", up)
        });
        [Some(run), stop].into_iter().flatten().collect()
    }
}

const CONTAINERS: &str = "containers";

/// It takes a second click: whoever uses the container loses it, and one that was started to be
/// removed when it ends cannot be started again.
fn stop(label: SharedString, explanation: &'static str, ids: Vec<Arc<str>>) -> Command {
    Command {
        look: Look::Stop,
        verb: "stop",
        parts: CONTAINERS,
        label,
        explanation,
        confirms: true,
        starts_group: false,
        work: Arc::new(move || stop_containers(&ids)),
    }
}

/// Its first name, or its ID if it has none.
pub fn image_name(image: &ImageInfo) -> SharedString {
    SharedString::from(&**image.tags.first().unwrap_or(&image.id))
}

/// Those made from `image`, whether they run or not.
pub fn containers_of<'a>(
    image: &'a ImageInfo,
    docker: &'a DockerSnapshot,
) -> impl Iterator<Item = &'a ContainerInfo> {
    let containers = docker.containers.iter().flatten();
    containers.filter(|container| container.image_id == image.id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::views::testing::fake_docker;

    fn labels(target: &impl Controlled<List = DockerSnapshot>) -> Vec<String> {
        let commands = target.commands(&fake_docker()).into_iter();
        commands.map(|command| command.label.to_string()).collect()
    }

    #[test]
    fn offers_what_makes_sense_for_the_container() {
        let container = |state| ContainerInfo {
            state,
            ..fake_docker().containers.unwrap()[0].clone()
        };
        assert_eq!(labels(&container(ContainerState::Created)), ["Start"]);
        assert_eq!(labels(&container(ContainerState::Exited)), ["Start"]);
        assert_eq!(labels(&container(ContainerState::Running)), ["Stop"]);
        assert_eq!(labels(&container(ContainerState::Restarting)), ["Stop"]);
        assert_eq!(
            labels(&container(ContainerState::Paused)),
            ["Resume", "Stop"]
        );
        assert!(labels(&container(ContainerState::Removing)).is_empty());
        let past = ContainerInfo {
            live: None,
            ..container(ContainerState::Running)
        };
        assert!(labels(&past).is_empty());
    }

    #[test]
    fn an_image_stops_only_its_own_containers() {
        let images = fake_docker().images.unwrap();
        assert_eq!(labels(&images[0]), ["Run"]);
        assert_eq!(labels(&images[1]), ["Run", "Stop 2 containers"]);
        let past = ImageInfo {
            live: None,
            ..images[1].clone()
        };
        assert!(labels(&past).is_empty());
    }
}
