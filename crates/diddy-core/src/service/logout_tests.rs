use std::fs;

use super::oauth::tests::{MockServer, wait};
use super::test_homeserver::login_request;
use super::*;

#[test]
fn local_logout_retries_file_backed_credentials() {
    retry_logout(false);
}

#[test]
fn local_logout_retries_after_the_keychain_entry_is_gone() {
    retry_logout(true);
}

fn retry_logout(keychain: bool) {
    let server = MockServer::start();
    let dir = tempfile::tempdir().unwrap();
    let paths = AppPaths::in_dir(dir.path());
    let (core, events) = Core::new(paths.clone()).unwrap();
    wait(core.login(login_request(server.url.clone()))).unwrap();
    let file = paths.session_file();
    let stored = session::load(&file).unwrap().unwrap();
    if keychain {
        session::tests::leave_keychain_metadata(&file, &stored);
    }
    for path in paths.personal_files() {
        fs::write(path, b"private").unwrap();
    }
    let logged_out = || {
        std::iter::from_fn(|| events.try_recv().ok())
            .filter(|event| matches!(event, CoreEvent::Session(SessionState::LoggedOut)))
            .count()
    };

    // A directory makes remove_file fail even as root and on Windows.
    let saved = file.with_extension("saved");
    fs::rename(&file, &saved).unwrap();
    fs::create_dir(&file).unwrap();
    for _ in 0..2 {
        wait(core.logout_locally()).unwrap_err();
        assert_eq!(logged_out(), 0);
        assert!(stored.store_dir.is_dir());
        assert!(paths.personal_files().iter().all(|path| path.exists()));
    }

    wait(core.restore()).unwrap_err();
    assert_eq!(logged_out(), 0);
    fs::remove_dir(&file).unwrap();
    fs::rename(saved, &file).unwrap();
    if !keychain {
        assert!(session::load(&file).unwrap().is_some());
    }
    wait(core.logout_locally()).unwrap();
    assert!(!file.exists());
    assert!(!stored.store_dir.exists());
    assert!(paths.personal_files().iter().all(|path| !path.exists()));
    assert_eq!(logged_out(), 1);
    wait(core.logout_locally()).unwrap();
    assert_eq!(logged_out(), 0);
}

#[test]
fn recovery_dismissal_stays_with_the_user_after_logout() {
    let server = MockServer::start();
    let dir = tempfile::tempdir().unwrap();
    let paths = AppPaths::in_dir(dir.path());
    let (core, _events) = Core::new(paths.clone()).unwrap();
    let login = |name: &str| {
        let mut request = login_request(server.url.clone());
        request.username = name.to_owned();
        wait(core.login(request)).unwrap();
        let stored = session::load(&paths.session_file()).unwrap().unwrap();
        stored.session.meta().user_id.to_string()
    };
    let alice = login("alice");
    wait(core.edit_onboarding(move |state| {
        state.finish();
        state.dismiss_recovery(&alice);
    }))
    .unwrap();
    assert!(
        wait(core.onboarding())
            .unwrap()
            .recovery_dismissed("@alice:localhost")
    );
    wait(core.logout_locally()).unwrap();

    server.set_user_id("@bob:localhost");
    let bob = login("bob");
    assert_eq!(bob, "@bob:localhost");
    let state = wait(core.onboarding()).unwrap();
    assert!(state.done);
    assert!(!state.recovery_dismissed(&bob));
    wait(core.logout_locally()).unwrap();
}
