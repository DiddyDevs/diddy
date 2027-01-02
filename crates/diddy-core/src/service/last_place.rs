//! Where an account was last, for the UI to open it there again. The UI says so at every move; it
//! is written once the user stays for a moment. Until then the core holds it, so that it outlasts
//! a switch of accounts: a session writes it before it ends, and reading it writes it first.

use std::io;

use matrix_sdk_ui::room_list_service::RoomListLoadingState;

use super::*;

const WRITE_AFTER: Duration = Duration::from_secs(1);

#[derive(Default)]
pub(super) struct LastPlace {
    unwritten: std::sync::Mutex<Unwritten>,
    /// Held while the file is written or removed. Its own lock: writing syncs to disk, and
    /// `active` is what every request waits for.
    file: Mutex<()>,
}

#[derive(Default)]
struct Unwritten {
    /// Counts the moves, so that only the timer of the latest one writes.
    turn: u64,
    place: Option<Place>,
}

/// Whether the sync has told of every room: `known` of those the server counts. It counts the
/// invitations and spaces too.
fn all_listed(loading: &RoomListLoadingState, known: usize) -> bool {
    matches!(
        loading,
        RoomListLoadingState::Loaded {
            maximum_number_of_rooms: Some(total),
        } if known >= *total as usize
    )
}

struct Place {
    /// Whose place it is.
    user_id: String,
    device_id: String,
    json: Vec<u8>,
}

impl LastPlace {
    fn unwritten(&self) -> std::sync::MutexGuard<'_, Unwritten> {
        self.unwritten
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

impl Core {
    /// Remembers `json` as where the account of `session` opens, see [`AppPaths::last_place_file`].
    /// Taken at once, so that [`Core::last_place`] asked right after has it.
    pub fn save_last_place(&self, session: &SessionState, json: Vec<u8>) {
        let SessionState::LoggedIn { user_id, device_id } = session else {
            return;
        };
        let turn = {
            let mut unwritten = self.inner.last_place.unwritten();
            unwritten.turn += 1;
            unwritten.place = Some(Place {
                user_id: user_id.clone(),
                device_id: device_id.clone(),
                json,
            });
            unwritten.turn
        };
        let core = self.downgrade();
        self.spawn(async move {
            crate::tasks::time::sleep(WRITE_AFTER).await;
            let Some(core) = core.upgrade() else {
                return;
            };
            if core.inner.last_place.unwritten().turn == turn {
                core.write_last_place_now().await;
            }
        });
    }

    /// What [`Core::save_last_place`] got last, from the file once it is written there.
    pub fn last_place(&self) -> CoreFuture<Option<Vec<u8>>> {
        let core = self.clone();
        self.run(async move {
            core.write_last_place_now().await;
            let path = core.inner.paths.last_place_file();
            let read =
                crate::tasks::task::spawn_blocking(move || crate::private_file::read(path)).await;
            match read.map_err(crate::tasks::error)? {
                Ok(json) => Ok(Some(json)),
                Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
                Err(err) => Err(err.into()),
            }
        })
    }

    /// Writes what is still held, for the app to quit.
    pub fn flush_last_place(&self) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            core.write_last_place_now().await;
            Ok(())
        })
    }

    /// Reports [`CoreEvent::RoomsListed`], behind the lists it is about.
    pub(super) async fn watch_rooms_listed(self, client: Client, sync: Arc<SyncService>) {
        let rooms = match sync.room_list_service().all_rooms().await {
            Ok(rooms) => rooms,
            Err(err) => {
                warn!("watching the room list failed: {err:#}");
                return;
            }
        };
        let mut loading = rooms.loading_state();
        // Before the first look, or a room that arrives in between is missed.
        let mut updates = client.subscribe_to_all_room_updates();
        while !all_listed(&loading.get(), client.rooms().len()) {
            tokio::select! {
                changed = loading.next() => if changed.is_none() { return },
                update = updates.recv() => if matches!(update, Err(RecvError::Closed)) { return },
            }
        }
        self.emit_room_state(&client).await;
        self.emit(CoreEvent::RoomsListed);
    }

    pub(super) async fn write_last_place_now(&self) {
        let written =
            self.write_last_place_with(|path, json| crate::private_file::write(path, json));
        if let Err(err) = written.await {
            warn!("saving the last place failed: {err}");
        }
    }

    async fn write_last_place_with(
        &self,
        write: impl FnOnce(&Path, Vec<u8>) -> io::Result<()> + crate::tasks::SendOutsideWasm + 'static,
    ) -> io::Result<()> {
        let _file = self.inner.last_place.file.lock().await;
        let Some(place) = self.inner.last_place.unwritten().place.take() else {
            return Ok(());
        };
        // Signing out removes the file once the session is gone, and waits for `file` to do so.
        let signed_in = self
            .inner
            .active
            .lock()
            .await
            .as_ref()
            .is_some_and(|active| {
                let meta = active.stored.session.meta();
                meta.user_id.as_str() == place.user_id && meta.device_id.as_str() == place.device_id
            });
        if !signed_in {
            return Ok(());
        }
        let path = self.inner.paths.last_place_file();
        crate::tasks::task::spawn_blocking(move || write(&path, place.json))
            .await
            // The browser's error of a task is no `Error`.
            .map_err(|err| io::Error::other(err.to_string()))?
    }

    /// Forgets what is held and waits for a write under way, so that none follows the removal of
    /// the file for as long as the guard lives.
    pub(super) async fn stop_saving_last_place(&self) -> tokio::sync::MutexGuard<'_, ()> {
        let file = self.inner.last_place.file.lock().await;
        self.inner.last_place.unwritten().place = None;
        file
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use super::super::test_homeserver::{Homeserver, sign_in, until};
    use super::*;

    fn session() -> SessionState {
        SessionState::LoggedIn {
            user_id: super::super::test_homeserver::ALICE.into(),
            device_id: "DEVICE".into(),
        }
    }

    #[test]
    fn a_list_is_whole_once_it_has_what_the_server_counts() {
        let loaded = |maximum_number_of_rooms| RoomListLoadingState::Loaded {
            maximum_number_of_rooms,
        };
        assert!(!all_listed(&RoomListLoadingState::NotLoaded, 5));
        assert!(!all_listed(&loaded(None), 5));
        assert!(!all_listed(&loaded(Some(3)), 2));
        assert!(all_listed(&loaded(Some(3)), 3));
        assert!(all_listed(&loaded(Some(0)), 0));
    }

    #[tokio::test]
    async fn a_list_that_comes_in_parts_is_reported_once_whole() {
        let (homeserver, server, _dir, core, events) = Homeserver::start("!a:x.org").await;
        homeserver.lock().total = Some(2);
        sign_in(&homeserver, &core, &server, &events).await;
        // Nothing says so while a room is missing.
        crate::tasks::time::sleep(Duration::from_millis(500)).await;
        while let Ok(event) = events.0.try_recv() {
            assert!(!matches!(event, CoreEvent::RoomsListed));
        }

        homeserver.add_room("!b:x.org", serde_json::json!({}));
        let mut listed = Vec::new();
        let whole = async {
            loop {
                match events.0.recv().await.unwrap() {
                    CoreEvent::Rooms(rooms) => listed = rooms,
                    CoreEvent::RoomsListed => break,
                    _ => {}
                }
            }
        };
        crate::tasks::time::timeout(Duration::from_secs(60), whole)
            .await
            .expect("the whole list is not reported");
        // The list with the room is out by then.
        assert!(listed.is_empty() || listed.iter().any(|room| room.id == "!b:x.org"));
        assert!(core.rooms().iter().any(|room| room.id == "!b:x.org"));
    }

    async fn read(core: &Core) -> Option<Vec<u8>> {
        core.last_place().await.unwrap()
    }

    #[tokio::test]
    async fn the_latest_place_is_there_at_once_and_after_the_session_ends() {
        let (homeserver, server, dir, core, events) = Homeserver::start("!a:x.org").await;
        sign_in(&homeserver, &core, &server, &events).await;
        core.save_last_place(&session(), b"one".to_vec());
        assert_eq!(read(&core).await.unwrap(), b"one");

        // Left before the second is over, as by a switch that keeps no session running.
        core.save_last_place(&session(), b"two".to_vec());
        core.shut_down().await.unwrap();
        let file = AppPaths::in_dir(dir.path()).last_place_file();
        assert_eq!(std::fs::read(file).unwrap(), b"two");
    }

    #[tokio::test]
    async fn another_account_in_between_loses_nothing() {
        let (homeserver, server, _dir, mut core, events) = Homeserver::start("!a:x.org").await;
        sign_in(&homeserver, &core, &server, &events).await;
        // Whether the account left goes on running or stops.
        for keep_running in [true, false] {
            let added = core.add_account("example.org".into()).await.unwrap();
            let place = format!("running: {keep_running}").into_bytes();
            core.save_last_place(&session(), place.clone());
            let other = core
                .switch_account(added.id, None, keep_running)
                .await
                .unwrap();
            assert_eq!(read(&other.core).await, None);
            let running = keep_running.then(|| core.clone());
            let back = other
                .core
                .switch_account(crate::accounts::ORIGINAL_ID.into(), running, true)
                .await
                .unwrap();
            core = back.core;
            if !keep_running {
                assert!(core.restore().await.unwrap());
            }
            assert_eq!(read(&core).await, Some(place));
        }
    }

    #[tokio::test]
    async fn a_slow_write_holds_up_no_request_and_signing_out_waits_for_it() {
        let (homeserver, server, dir, core, events) = Homeserver::start("!a:x.org").await;
        sign_in(&homeserver, &core, &server, &events).await;
        core.save_last_place(&session(), b"here".to_vec());
        let (started, has_started) = mpsc::channel();
        let (finish, may_finish) = mpsc::channel();
        let writer = core.clone();
        let write = tokio::spawn(async move {
            writer
                .write_last_place_with(move |path, json| {
                    started.send(()).unwrap();
                    may_finish.recv().unwrap();
                    crate::private_file::write(path, json)
                })
                .await
        });
        until("the write starts", async || has_started.try_recv().is_ok()).await;

        // The session is free for others meanwhile.
        crate::tasks::time::timeout(Duration::from_secs(5), core.client())
            .await
            .expect("the write holds the session")
            .unwrap();
        let logout = tokio::spawn(core.logout_locally());
        crate::tasks::time::sleep(Duration::from_millis(200)).await;
        assert!(!logout.is_finished(), "signing out did not wait");

        finish.send(()).unwrap();
        write.await.unwrap().unwrap();
        logout.await.unwrap().unwrap();
        assert!(!AppPaths::in_dir(dir.path()).last_place_file().exists());

        // Nor does a move noted late bring it back.
        core.save_last_place(&session(), b"late".to_vec());
        assert_eq!(read(&core).await, None);
    }
}
