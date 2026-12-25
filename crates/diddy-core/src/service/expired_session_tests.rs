//! A saved session that the server has ended: it refuses the access token and
//! the refresh token, and goes on answering `/versions`. The app has to say so,
//! stop asking, and still be able to sign out.

use web_time::{Duration, Instant};

use super::oauth::tests::{MockServer, query_of, quit, redirect, wait};
use super::*;
use crate::events::SyncState;

/// Instead of the app's, so that the silence after it can be short.
const RUNNING_HOLD: Duration = Duration::from_millis(200);

#[test]
fn a_rejected_matrix_refresh_token_stops_the_sync_and_lets_the_user_sign_out() {
    let server = MockServer::start();
    let dir = tempfile::tempdir().unwrap();
    let paths = AppPaths::in_dir(dir.path());

    let (core, _events) = Core::new(paths.clone()).unwrap();
    wait(core.login(LoginRequest {
        homeserver: server.url.clone(),
        username: "alice".to_owned(),
        password: "secret".to_owned(),
    }))
    .unwrap();
    quit(core);

    restore_expired_and_sign_out(&server, &paths);
}

#[test]
fn a_rejected_oauth_refresh_token_stops_the_sync_and_lets_the_user_sign_out() {
    let server = MockServer::start();
    let dir = tempfile::tempdir().unwrap();
    let paths = AppPaths::in_dir(dir.path());

    let (core, _events) = Core::new(paths.clone()).unwrap();
    let authorization = wait(core.oauth_begin(server.request(false)))
        .unwrap()
        .expect("not cancelled");
    let browser = redirect(&query_of(&authorization.url), "code=the-code");
    assert!(wait(core.oauth_complete()).unwrap());
    drop(browser);
    quit(core);

    // The mock has no revocation endpoint that the SDK would use, so this
    // only passes because nothing is left to revoke.
    restore_expired_and_sign_out(&server, &paths);
}

fn restore_expired_and_sign_out(server: &MockServer, paths: &AppPaths) {
    server.revoke();
    let (core, events) = Core::new(paths.clone()).unwrap();
    *core.inner.running_hold.lock().unwrap() = RUNNING_HOLD;
    assert!(wait(core.restore()).unwrap());

    let mut seen = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(120);
    while !seen
        .iter()
        .any(|event| matches!(event, CoreEvent::SessionExpired))
    {
        assert!(Instant::now() < deadline, "no expiry was reported");
        std::thread::sleep(Duration::from_millis(20));
        seen.extend(std::iter::from_fn(|| events.try_recv().ok()));
    }
    // The UI forgets an expiry when it hears of a new session.
    let announced = seen
        .iter()
        .position(|event| matches!(event, CoreEvent::Session(SessionState::LoggedIn { .. })));
    let expired = seen
        .iter()
        .position(|event| matches!(event, CoreEvent::SessionExpired));
    assert!(announced.is_some() && announced < expired, "{seen:?}");

    assert_settles(server, &events, &mut seen, 0);
    // "Try again" asks once more, and that is all.
    let before = seen.len();
    wait(core.retry_sync()).unwrap();
    assert_settles(server, &events, &mut seen, before);

    wait(core.logout()).unwrap();
    assert!(!paths.session_file().exists());
}

/// The sync that was started (its states are those from `seen[from..]` on) is
/// stopped and then left alone: no further state reaches the UI, the last one
/// is not a failing sync's, and nobody asks for new tokens.
fn assert_settles(
    server: &MockServer,
    events: &async_channel::Receiver<CoreEvent>,
    seen: &mut Vec<CoreEvent>,
    from: usize,
) {
    let drain = || std::iter::from_fn(|| events.try_recv().ok()).collect::<Vec<_>>();
    // A slow machine takes long to get there. A start always reports a state
    // other than `Idle` first, so an `Idle` from before it does not count.
    let settled = |states: &[CoreEvent]| {
        let mut states = states.iter().filter_map(sync_of);
        states.any(|state| *state != SyncState::Idle)
            && states.next_back() == Some(&SyncState::Idle)
    };
    let deadline = Instant::now() + Duration::from_secs(120);
    while !settled(&seen[from..]) {
        assert!(
            Instant::now() < deadline,
            "the sync does not stop: {seen:?}"
        );
        std::thread::sleep(Duration::from_millis(20));
        seen.extend(drain());
    }
    let attempts = server.refresh_attempts();
    // Longer than a `Running` is held back, and than the first pause before a
    // failed sync is tried again (a second).
    std::thread::sleep(RUNNING_HOLD + Duration::from_secs(2));
    let later = drain();
    let states: Vec<_> = later.iter().filter_map(sync_of).collect();
    assert_eq!(states, Vec::<&SyncState>::new(), "the sync goes on");
    // A background task may still make its one request; a sync that goes on
    // makes hundreds in this time.
    let more = server.refresh_attempts() - attempts;
    assert!(
        more <= 5,
        "the server was asked {more} more times for new tokens"
    );
}

fn sync_of(event: &CoreEvent) -> Option<&SyncState> {
    match event {
        CoreEvent::Sync(state) => Some(state),
        _ => None,
    }
}
