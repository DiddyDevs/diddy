//! What a start does, and in which order the UI hears of it.

use matrix_sdk::media::MediaRetentionPolicy;

use super::oauth::tests::{MockServer, quit, wait};
use super::*;

fn client(core: &Core) -> Client {
    let handle = core.clone();
    wait(core.run(async move { handle.client().await })).unwrap()
}

#[test]
fn the_media_cache_is_bounded_whatever_the_store_remembers() {
    let server = MockServer::start();
    let dir = tempfile::tempdir().unwrap();
    let paths = AppPaths::in_dir(dir.path());
    let policy = |core: &Core| {
        let client = client(core);
        wait(core.run(async move { Ok(client.media().media_retention_policy().await?) })).unwrap()
    };

    let (core, _events) = Core::new(paths.clone()).unwrap();
    wait(core.login(LoginRequest {
        homeserver: server.url.clone(),
        username: "alice".to_owned(),
        password: "secret".to_owned(),
    }))
    .unwrap();
    assert_eq!(policy(&core), media_cache_policy());
    quit(core);

    // The one it has, then that of an older Diddy.
    for remembered in [None, Some(MediaRetentionPolicy::empty())] {
        let (core, _events) = Core::new(paths.clone()).unwrap();
        assert!(wait(core.restore()).unwrap());
        assert_eq!(policy(&core), media_cache_policy());
        if let Some(remembered) = remembered {
            let client = client(&core);
            wait(core.run(async move {
                client
                    .media()
                    .set_media_retention_policy(remembered)
                    .await?;
                Ok(())
            }))
            .unwrap();
            assert_eq!(policy(&core), remembered);
        }
        quit(core);
    }
    let (core, _events) = Core::new(paths).unwrap();
    assert!(wait(core.restore()).unwrap());
    assert_eq!(policy(&core), media_cache_policy());
    quit(core);
}
