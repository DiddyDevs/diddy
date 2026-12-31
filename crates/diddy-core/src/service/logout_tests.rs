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
