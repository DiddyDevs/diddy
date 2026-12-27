//! The stored session and its stores, opened while the app still builds its window: neither needs
//! the settings or the UI, and deriving the keys of the stores is the slowest part of a start.
//!
//! The stores have one owner at a time. Whoever opens them next, or changes the session, takes
//! what was preloaded first and waits until nothing is opening them any more ([`Slot`]).

use std::sync::{MutexGuard, PoisonError};

use matrix_sdk::config::StoreConfig;
use tokio::sync::oneshot;

use super::{Core, open_stores};
use crate::session::{self, StoredSession};
use crate::tasks::task::{JoinHandle, spawn_blocking};

#[cfg(test)]
mod spec;

/// Whether something was preloaded, and whether it still can be.
#[derive(Clone, Debug, Default)]
pub(super) enum Slot<T> {
    #[default]
    Unused,
    Running(T),
    /// Someone has taken it. The stores may belong to a client from now on.
    Over,
}

impl<T> Slot<T> {
    /// Keeps what `begin` starts, or does not start it any more.
    fn start(&mut self, begin: impl FnOnce() -> T) {
        if matches!(self, Self::Unused) {
            *self = Self::Running(begin());
        }
    }

    /// What was started, for the one who needs the stores next.
    fn take(&mut self) -> Option<T> {
        match std::mem::replace(self, Self::Over) {
            Self::Running(preload) => Some(preload),
            Self::Unused | Self::Over => None,
        }
    }
}

/// What [`Core::preload`] has under way.
pub(super) struct Preload {
    /// Whether the account was on screen, which decides how its stores are opened.
    on_screen: bool,
    /// Closed without an answer when the session could not be read.
    session: oneshot::Receiver<Option<StoredSession>>,
    stores: JoinHandle<Option<StoreConfig>>,
}

/// The session [`Core::preload`] has read.
pub(super) struct Preloaded {
    /// `None` when signed out.
    pub session: Option<StoredSession>,
    /// `None` when they could not be opened.
    pub stores: JoinHandle<Option<StoreConfig>>,
}

impl Core {
    /// Reads the stored session and opens its stores already, for the [`Core::restore`] that
    /// follows. What fails here counts for nothing: restoring does it again and reports it.
    pub fn preload(&self) {
        self.preload_slot().start(|| {
            let path = self.inner.paths.session_file();
            let root = self.inner.paths.root_dir().to_path_buf();
            let on_screen = self.is_on_screen();
            let (read, session) = oneshot::channel();
            let stores = self.spawn(async move {
                let stored = spawn_blocking(move || session::load(&path)).await;
                let stored = stored.ok()?.ok()?;
                // Fails when nobody waits for it any more.
                let _ = read.send(stored.clone());
                let stored = stored?;
                let lock = crate::profile_lock::store_lock(&root);
                let (dir, passphrase) = (&stored.store_dir, &stored.store_passphrase);
                open_stores(dir, passphrase, on_screen, lock).await.ok()
            });
            Preload {
                on_screen,
                session,
                stores,
            }
        });
    }

    fn preload_slot(&self) -> MutexGuard<'_, Slot<Preload>> {
        let slot = self.inner.preload.lock();
        slot.unwrap_or_else(PoisonError::into_inner)
    }

    /// What was preloaded, if that is what restoring would load now.
    pub(super) async fn take_preload(&self) -> Option<Preloaded> {
        let preload = self.preload_slot().take()?;
        let path = self.inner.paths.session_file();
        if preload.on_screen == self.is_on_screen()
            && let Ok(session) = preload.session.await
            && let Ok(Some(session)) = spawn_blocking(move || {
                session::is_current(&path, session.as_ref()).then_some(session)
            })
            .await
        {
            return Some(Preloaded {
                session,
                stores: preload.stores,
            });
        }
        let _ = preload.stores.await;
        None
    }

    /// Before the session or its stores change: closes what was preloaded.
    pub(super) async fn discard_preload(&self) {
        let Some(Preload { stores, .. }) = self.preload_slot().take() else {
            return;
        };
        let _ = stores.await;
    }
}

#[cfg(test)]
mod tests {
    use super::super::oauth::tests::{MockServer, quit, wait};
    use super::super::*;

    /// A profile that is signed in to `server`, and nothing runs.
    fn signed_in(server: &MockServer, dir: &tempfile::TempDir) -> AppPaths {
        let paths = AppPaths::in_dir(dir.path());
        let (core, _events) = Core::new(paths.clone()).unwrap();
        wait(core.login(LoginRequest {
            homeserver: server.url.clone(),
            username: "alice".to_owned(),
            password: "secret".to_owned(),
        }))
        .unwrap();
        quit(core);
        paths
    }

    fn sessions(events: &async_channel::Receiver<CoreEvent>) -> Vec<SessionState> {
        std::iter::from_fn(|| events.try_recv().ok())
            .filter_map(|event| match event {
                CoreEvent::Session(state) => Some(state),
                _ => None,
            })
            .collect()
    }

    /// Whether what `core` has preloaded is of use, with its stores open.
    fn is_of_use(core: &Core) -> bool {
        let handle = core.clone();
        wait(core.run(async move {
            let Some(preloaded) = handle.take_preload().await else {
                return Ok(false);
            };
            Ok(preloaded.session.is_some() && preloaded.stores.await?.is_some())
        }))
        .unwrap()
    }

    #[test]
    fn a_session_is_restored_from_what_was_preloaded() {
        let server = MockServer::start();
        let dir = tempfile::tempdir().unwrap();
        let paths = signed_in(&server, &dir);

        let (core, events) = Core::new(paths.clone()).unwrap();
        core.preload();
        assert!(wait(core.restore()).unwrap());
        assert!(matches!(
            *sessions(&events),
            [SessionState::Restoring, SessionState::LoggedIn { .. }]
        ));
        // Too late for this core, whose client has the stores.
        core.preload();
        assert!(!is_of_use(&core));
        quit(core);

        let (core, _events) = Core::new(paths).unwrap();
        core.preload();
        assert!(is_of_use(&core));
    }

    #[test]
    fn another_session_is_not_restored_from_what_was_preloaded() {
        let server = MockServer::start();
        let dir = tempfile::tempdir().unwrap();
        let paths = signed_in(&server, &dir);

        let (core, _events) = Core::new(paths.clone()).unwrap();
        core.preload();
        // It has to be read before it changes.
        let handle = core.clone();
        wait(core.run(async move {
            while matches!(&*handle.preload_slot(), super::Slot::Running(preload)
                if !preload.stores.is_finished())
            {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            Ok(())
        }))
        .unwrap();
        let mut other = session::load(&paths.session_file()).unwrap().unwrap();
        other.homeserver = "https://other.example.org/".to_owned();
        session::save(&paths.session_file(), &other).unwrap();
        assert!(!is_of_use(&core));
    }

    #[test]
    fn a_start_without_a_session_says_the_same_with_a_preload() {
        for contents in [None, Some("not a session")] {
            let answers = [false, true].map(|preload| {
                let dir = tempfile::tempdir().unwrap();
                let paths = AppPaths::in_dir(dir.path());
                if let Some(contents) = contents {
                    std::fs::create_dir_all(paths.data_dir()).unwrap();
                    std::fs::write(paths.session_file(), contents).unwrap();
                }
                let (core, events) = Core::new(paths).unwrap();
                if preload {
                    core.preload();
                }
                // Without the path, which is another one each time.
                let answer = wait(core.restore()).map_err(|err| err.chain().count());
                assert!(matches!(*sessions(&events), [SessionState::LoggedOut]));
                answer
            });
            assert_eq!(answers[0], answers[1]);
            assert_eq!(answers[0].is_err(), contents.is_some());
        }
    }
}
