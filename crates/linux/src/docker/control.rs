//! Runs and stops containers. All of it waits for Docker, so do not call it on the UI thread.

use std::{sync::Arc, time::Duration};

use monitor_core::FailureCause;
use serde::Deserialize;
use serde_json::json;

use super::{
    api::{Api, ApiError},
    locate::{Docker, Locator},
};
use crate::process_control::ControlFailure;

/// A container may take a while to stop: by default Docker gives it ten seconds, and it can ask for
/// more.
const TIMEOUT: Duration = Duration::from_secs(5 * 60);

/// Runs a container that has stopped, or that has never run. One that already runs is not a failure.
pub fn start_container(id: &str) -> Result<(), ControlFailure> {
    one(connect().and_then(|api| start(&api, id)))
}

/// Lets a paused container continue.
pub fn resume_container(id: &str) -> Result<(), ControlFailure> {
    one(connect().and_then(|api| post(&api, &format!("/containers/{id}/unpause"))))
}

/// Asks each container to end, and ends those that do not in time. One that has already stopped is
/// not a failure.
pub fn stop_containers(ids: &[Arc<str>]) -> Result<(), ControlFailure> {
    let total = ids.len();
    let failure = |failed, cause| ControlFailure {
        failed,
        total,
        cause,
    };
    let api = connect().map_err(|cause| failure(total, cause))?;
    let mut causes = ids.iter().filter_map(|id| stop(&api, id).err());
    match causes.next() {
        None => Ok(()),
        Some(first) => Err(failure(1 + causes.count(), first)),
    }
}

/// Runs an image in a new container, in the background and with nothing but the defaults of the
/// image, like `docker run --detach`.
pub fn run_image(reference: &str) -> Result<(), ControlFailure> {
    one(connect().and_then(|api| run(&api, reference).map(drop)))
}

fn one(result: Result<(), FailureCause>) -> Result<(), ControlFailure> {
    result.map_err(|cause| ControlFailure {
        failed: 1,
        total: 1,
        cause,
    })
}

fn connect() -> Result<Api, FailureCause> {
    match Locator::default().locate() {
        Docker::At(socket) => Ok(Api {
            socket,
            timeout: TIMEOUT,
        }),
        Docker::NotInstalled => Err(FailureCause::Other("Docker is not installed".into())),
        Docker::NotRunning => Err(FailureCause::Other("Docker is not running".into())),
        Docker::Elsewhere(_) => Err(FailureCause::Unsupported),
    }
}

fn post(api: &Api, path: &str) -> Result<(), FailureCause> {
    api.send("POST", path, "")?;
    Ok(())
}

fn start(api: &Api, id: &str) -> Result<(), FailureCause> {
    post(api, &format!("/containers/{id}/start"))
}

fn stop(api: &Api, id: &str) -> Result<(), FailureCause> {
    match api.send("POST", &format!("/containers/{id}/stop"), "") {
        // One that is removed when it ends may be gone already.
        Err(ApiError::Refused { status: 404, .. }) | Ok(_) => Ok(()),
        Err(error) => Err(error.into()),
    }
}

/// Returns the ID of the new container.
fn run(api: &Api, reference: &str) -> Result<String, FailureCause> {
    #[derive(Deserialize)]
    #[serde(rename_all = "PascalCase")]
    struct Created {
        id: String,
    }

    let request = json!({ "Image": reference }).to_string();
    let answer = api.send("POST", "/containers/create", &request)?;
    let created: Created = serde_json::from_str(&answer).map_err(|_| FailureCause::Malformed)?;
    start(api, &created.id)?;
    Ok(created.id)
}

#[cfg(test)]
mod tests {
    use std::env;

    use monitor_core::{Collector, ContainerState};

    use super::*;
    use crate::docker::{DockerCollector, api::testing::fake_docker};

    #[test]
    fn asks_docker_for_what_is_wanted() {
        let folder = tempfile::tempdir().unwrap();
        let (api, requests) = fake_docker(folder.path(), |request| match request {
            "POST /containers/create" => (201, r#"{"Id":"new","Warnings":[]}"#.into()),
            "POST /containers/gone/stop" => (404, r#"{"message":"No such container"}"#.into()),
            "POST /containers/stuck/stop" => (500, r#"{"message":"It is stuck"}"#.into()),
            "POST /containers/stopped/stop" => (304, String::new()),
            _ => (204, String::new()),
        });
        assert_eq!(run(&api, "say \"hi\":latest").unwrap(), "new");
        assert_eq!(
            *requests.lock().unwrap(),
            [
                r#"POST /containers/create {"Image":"say \"hi\":latest"}"#,
                "POST /containers/new/start",
            ]
        );
        assert_eq!(stop(&api, "running"), Ok(()));
        assert_eq!(stop(&api, "stopped"), Ok(()));
        assert_eq!(stop(&api, "gone"), Ok(()));
        let stuck = FailureCause::Other("It is stuck".into());
        assert_eq!(stop(&api, "stuck"), Err(stuck));
    }

    /// Give it the name of an image that this machine has, and that keeps running by itself. Acts on
    /// no other container than its own, and removes that.
    #[test]
    #[ignore = "needs Docker and MONITOR_TEST_IMAGE"]
    fn runs_and_stops_a_container() {
        struct Removed<'a>(&'a Api, String);

        impl Drop for Removed<'_> {
            fn drop(&mut self) {
                let path = format!("/containers/{}?force=true&v=true", self.1);
                self.0.send("DELETE", &path, "").unwrap();
            }
        }

        let image = env::var("MONITOR_TEST_IMAGE").unwrap();
        let api = connect().unwrap();
        let container = Removed(&api, run(&api, &image).unwrap());
        let id = &container.1;
        let mut collector = DockerCollector::new();
        let mut state = || {
            std::thread::sleep(Duration::from_millis(200));
            let containers = collector.collect().containers.unwrap();
            let is_ours = |live: &monitor_core::LiveContainer| *live.id == **id;
            let mut found = containers.into_iter();
            found
                .find(|it| it.live.as_ref().is_some_and(is_ours))
                .unwrap()
                .state
        };
        assert_eq!(state(), ContainerState::Running);
        stop_containers(&[id.as_str().into()]).unwrap();
        assert_eq!(state(), ContainerState::Exited);
        stop_containers(&[id.as_str().into()]).unwrap();
        start_container(id).unwrap();
        assert_eq!(state(), ContainerState::Running);
        start_container(id).unwrap();
        post(&api, &format!("/containers/{id}/pause")).unwrap();
        assert_eq!(state(), ContainerState::Paused);
        resume_container(id).unwrap();
        assert_eq!(state(), ContainerState::Running);
    }
}
