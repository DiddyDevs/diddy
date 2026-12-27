//! The stores of an account have one client at a time, so they are opened
//! without the SDK's cross-process lock and its write every 50 ms.

use matrix_sdk::Client;

use super::oauth::tests::{MockServer, quit, wait};
use super::*;

fn sign_in(server: &MockServer, paths: &AppPaths) -> (Core, async_channel::Receiver<CoreEvent>) {
    let (core, events) = Core::new(paths.clone()).unwrap();
    wait(core.login(LoginRequest {
        homeserver: server.url.clone(),
        username: "alice".to_owned(),
        password: "secret".to_owned(),
    }))
    .unwrap();
    (core, events)
}

fn client(core: &Core) -> Client {
    let handle = core.clone();
    wait(core.run(async move { handle.client().await })).unwrap()
}

/// `held` is what a request still under way has of the session that ended.
fn assert_closed(core: &Core, held: Client) {
    let closed = wait(
        core.run(async move { Ok(held.state_store().get_custom_value(b"probe").await.is_err()) }),
    );
    assert!(closed.unwrap(), "the stores are still open");
}

/// Neither the client nor the encryption sync it has started holds the lock.
fn assert_unlocked(core: &Core) {
    let client = client(core);
    assert_eq!(client.cross_process_lock_config().holder_name(), None);
    let handle = core.clone();
    let guard = wait(core.run(async move {
        let client = handle.client().await?;
        Ok(client.encryption().spin_lock_store(Some(1000)).await?)
    }))
    .unwrap();
    assert!(guard.is_none(), "the crypto store has a lock");
}

#[test]
fn a_signed_in_account_takes_no_store_lock() {
    let server = MockServer::start();
    let dir = tempfile::tempdir().unwrap();
    let paths = AppPaths::in_dir(dir.path());

    let (core, _events) = sign_in(&server, &paths);
    assert_unlocked(&core);
    quit(core);

    let (core, _events) = Core::new(paths).unwrap();
    assert!(wait(core.restore()).unwrap());
    assert_unlocked(&core);
    quit(core);
}

#[test]
fn an_account_left_while_it_is_restored_goes_on_in_the_background() {
    let server = MockServer::start();
    let dir = tempfile::tempdir().unwrap();
    let paths = AppPaths::in_dir(dir.path());
    let (core, _events) = sign_in(&server, &paths);
    quit(core);

    let (core, events) = Core::new(paths).unwrap();
    let added = wait(core.add_account("example.org".into())).unwrap();
    let restore = core.restore();
    while !matches!(
        events.recv_blocking().unwrap(),
        CoreEvent::Session(SessionState::Restoring)
    ) {}
    let switched = wait(core.switch_account(added.id.clone(), None, true)).unwrap();
    // Signed in by the time it was left, so its core is kept, not forgotten
    // with its sync running.
    assert!(switched.left_running);
    assert!(wait(restore).unwrap());
    // A second switch asked of the account just left would do it again.
    assert!(wait(core.switch_account(added.id, None, true)).is_err());
    quit(core);
}

#[test]
fn an_account_that_stops_on_leaving_cannot_write_to_its_stores_any_more() {
    let server = MockServer::start();
    let dir = tempfile::tempdir().unwrap();
    let paths = AppPaths::in_dir(dir.path());
    let (core, _events) = sign_in(&server, &paths);
    let added = wait(core.add_account("example.org".into())).unwrap();
    let held = client(&core);

    wait(core.switch_account(added.id, None, false)).unwrap();

    assert_closed(&core, held);
}

/// Windows deletes no open files.
#[test]
fn signing_out_closes_the_stores_it_deletes() {
    let server = MockServer::start();
    let dir = tempfile::tempdir().unwrap();
    let paths = AppPaths::in_dir(dir.path());
    let (core, _events) = sign_in(&server, &paths);
    let held = client(&core);

    wait(core.logout_locally()).unwrap();

    assert_closed(&core, held);
}
