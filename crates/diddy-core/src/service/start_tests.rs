//! What a start does, and in which order the UI hears of it.

use matrix_sdk::media::MediaRetentionPolicy;

use super::oauth::tests::{MockServer, quit, wait};
use super::*;

fn sign_in(server: &MockServer, paths: AppPaths) -> Core {
    let (core, _events) = Core::new(paths).unwrap();
    wait(core.login(LoginRequest {
        homeserver: server.url.clone(),
        username: "alice".to_owned(),
        password: "secret".to_owned(),
    }))
    .unwrap();
    core
}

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

    let core = sign_in(&server, paths.clone());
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

/// How many of the lists with the rooms have come.
fn lists(events: &async_channel::Receiver<CoreEvent>) -> usize {
    std::iter::from_fn(|| events.try_recv().ok())
        .filter(|event| {
            matches!(
                event,
                CoreEvent::Invites(_)
                    | CoreEvent::LeftRooms(_)
                    | CoreEvent::Spaces(_)
                    | CoreEvent::Rooms(_)
            )
        })
        .count()
}

#[test]
fn the_first_rooms_wait_for_the_session() {
    let server = MockServer::start();
    let dirs = [(); 2].map(|()| tempfile::tempdir().unwrap());
    let signed_in = sign_in(&server, AppPaths::in_dir(dirs[0].path()));
    let client = client(&signed_in);
    // A core of its own: nobody else has it send anything.
    let (core, events) = Core::new(AppPaths::in_dir(dirs[1].path())).unwrap();
    for starts in [false, true] {
        let (announce, announced) = tokio::sync::oneshot::channel();
        let (handle, client, heard) = (core.clone(), client.clone(), events.clone());
        let sent = wait(core.run(async move {
            let mut first = std::pin::pin!(handle.emit_first_room_state(&client, announced));
            let early = tokio::time::timeout(Duration::from_millis(300), &mut first).await;
            assert!(early.is_err(), "it does not wait");
            assert_eq!(lists(&heard), 0);
            if starts {
                announce.send(()).unwrap();
            } else {
                drop(announce);
            }
            Ok(first.await)
        }))
        .unwrap();
        assert_eq!(sent, starts);
        assert_eq!(lists(&events), if starts { 4 } else { 0 });
    }
    quit(signed_in);
}
