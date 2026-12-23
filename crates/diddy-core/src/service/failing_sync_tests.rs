//! A server that answers `/versions` and refuses every sync: the sync has to be
//! tried again, but not as fast as the server answers.

use std::time::Duration;

use super::oauth::tests::{MockServer, quit, wait};
use super::*;

#[test]
fn a_sync_that_keeps_failing_is_not_retried_without_a_pause() {
    let server = MockServer::start();
    let dir = tempfile::tempdir().unwrap();

    let (core, _events) = Core::new(AppPaths::in_dir(dir.path())).unwrap();
    wait(core.login(LoginRequest {
        homeserver: server.url.clone(),
        username: "alice".to_owned(),
        password: "secret".to_owned(),
    }))
    .unwrap();

    std::thread::sleep(Duration::from_secs(5));
    let asked = server.sync_requests();
    // Room list and encryption each ask once per attempt: at once, again, and
    // after one and two more seconds.
    assert!((3..=12).contains(&asked), "{asked} sync requests");
    quit(core);
}
