//! A server that answers `/versions` and refuses every sync: the sync has to be
//! tried again, but not as fast as the server answers.

use web_time::{Duration, Instant};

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

    // It is tried again. A slow machine takes long to get there.
    let deadline = Instant::now() + Duration::from_secs(120);
    while server.sync_requests() < 3 {
        assert!(Instant::now() < deadline, "the sync is not tried again");
        std::thread::sleep(Duration::from_millis(20));
    }
    let before = server.sync_requests();
    std::thread::sleep(Duration::from_secs(2));
    let asked = server.sync_requests() - before;
    // Room list and encryption each ask once per attempt, and the pauses
    // between attempts grow from one second.
    assert!(asked <= 12, "{asked} sync requests");
    quit(core);
}
