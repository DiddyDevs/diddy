//! Tells the server again and again that the user is there.
//!
//! A server shows somebody as offline once it has not heard from them for a
//! while: Synapse after 30 seconds. The classic sync counts as a sign of life,
//! but not Synapse's sliding sync, which Diddy uses. So without this, everybody
//! who uses Diddy looks offline a minute after they signed in.

use std::time::Duration;

use matrix_sdk::config::RequestConfig;
use matrix_sdk::ruma::api::client::presence::{get_presence, set_presence};
use matrix_sdk::ruma::api::error::ErrorKind;
use matrix_sdk::ruma::presence::PresenceState;
use matrix_sdk::{Client, HttpError};
use tracing::debug;

use super::WeakCore;
use crate::presence::Presence;

/// Below the 30 seconds of Synapse, and above the 10 seconds between two
/// changes of the presence that its rate limit asks for.
const EVERY: Duration = Duration::from_secs(20);
/// How often a server is asked that does not seem to keep presence at all;
/// large ones switch it off.
const SELDOM: Duration = Duration::from_secs(15 * 60);
/// How many times in a row the server has to say that the user is offline
/// before it counts as one of those. More than once, as the answer may come
/// from a part of the server that has not heard of the change yet.
const MISSES: u32 = 3;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

/// Learns whether the server keeps presence, and how often to tell it.
#[derive(Debug)]
pub(super) struct Keeper {
    every: Duration,
    /// The server has shown the presence it was told.
    kept: bool,
    misses: u32,
}

impl Default for Keeper {
    fn default() -> Self {
        Self::new(EVERY)
    }
}

impl Keeper {
    fn new(every: Duration) -> Self {
        Self {
            every,
            kept: false,
            misses: 0,
        }
    }

    fn pause(&self) -> Duration {
        if self.misses < MISSES {
            self.every
        } else {
            SELDOM
        }
    }

    /// What the server shows for a user it was just told is there; `None` if
    /// it knows no presence.
    fn saw(&mut self, shown: Option<&PresenceState>) {
        if shown.is_some_and(|shown| *shown != PresenceState::Offline) {
            self.kept = true;
            self.misses = 0;
        } else {
            self.misses += 1;
        }
    }
}

/// Whether the server refused because it has no presence, and not because of
/// the network or too many requests.
fn refused(err: &HttpError) -> bool {
    err.client_api_error_kind()
        .is_some_and(|kind| !matches!(kind, ErrorKind::LimitExceeded(_)))
}

impl WeakCore {
    /// Runs until the user signs out.
    pub(super) async fn keep_presence(self, client: Client, mut keeper: Keeper) {
        loop {
            crate::tasks::time::sleep(keeper.pause()).await;
            let Some(core) = self.upgrade() else {
                return;
            };
            // Not between a change of the user and its request, see
            // `Core::publish_presence`.
            let _publish = core.inner.presence_publish.lock().await;
            let settings = core.inner.presence.lock().await.clone();
            let idle = core.inner.idle.load(std::sync::atomic::Ordering::Relaxed);
            let published = settings.published_presence(core.is_on_screen(), idle);
            // Silence is what makes one offline.
            if published == Presence::Invisible {
                continue;
            }
            let told = tell(&client, published, settings.status_message).await;
            let shown = match told {
                Ok(()) if keeper.kept => continue,
                Ok(()) => shown(&client).await.map(Some),
                Err(err) => Err(err),
            };
            match shown {
                Ok(shown) => keeper.saw(shown.as_ref()),
                Err(err) if refused(&err) => keeper.saw(None),
                Err(err) => debug!("keeping the presence failed: {err:#}"),
            }
        }
    }
}

/// Without a second attempt: the next one comes soon anyway.
fn once() -> RequestConfig {
    RequestConfig::new()
        .disable_retry()
        .timeout(REQUEST_TIMEOUT)
}

/// The status message goes along, as the server forgets it otherwise.
async fn tell(
    client: &Client,
    presence: Presence,
    status_message: Option<String>,
) -> Result<(), HttpError> {
    let Some(user_id) = client.user_id() else {
        return Ok(());
    };
    let mut request = set_presence::v3::Request::new(user_id.to_owned(), presence.to_matrix());
    request.status_msg = status_message;
    client.send(request).with_request_config(once()).await?;
    Ok(())
}

async fn shown(client: &Client) -> Result<PresenceState, HttpError> {
    let Some(user_id) = client.user_id() else {
        return Ok(PresenceState::Offline);
    };
    let request = get_presence::v3::Request::new(user_id.to_owned());
    let response = client.send(request).with_request_config(once()).await?;
    Ok(response.presence)
}

#[cfg(test)]
mod tests {
    use web_time::Instant;

    use super::super::oauth::tests::{MockServer, quit, wait};
    use super::super::*;
    use super::*;

    #[test]
    fn a_server_with_presence_is_told_before_it_forgets() {
        let mut keeper = Keeper::default();
        assert!(keeper.pause() < Duration::from_secs(30));
        keeper.saw(Some(&PresenceState::Unavailable));
        assert!(keeper.kept, "idle is not offline either");
        assert_eq!(keeper.pause(), EVERY);
    }

    #[test]
    fn a_server_without_presence_is_asked_seldom() {
        let mut keeper = Keeper::default();
        keeper.saw(Some(&PresenceState::Offline));
        keeper.saw(None);
        assert_eq!(keeper.pause(), EVERY, "it may just be slow");
        keeper.saw(Some(&PresenceState::Offline));
        assert_eq!(keeper.pause(), SELDOM);
        // Somebody switched it on.
        keeper.saw(Some(&PresenceState::Online));
        assert_eq!(keeper.pause(), EVERY);
    }

    #[test]
    fn the_server_hears_of_the_user_again_until_they_are_away() {
        let server = MockServer::start();
        let dir = tempfile::tempdir().unwrap();
        let (core, _events) = Core::new(AppPaths::in_dir(dir.path())).unwrap();
        wait(core.login(crate::service::test_homeserver::login_request(
            server.url.clone(),
        )))
        .unwrap();
        let handle = core.clone();
        let client = wait(core.run(async move { handle.client().await })).unwrap();
        let keeper = Keeper::new(Duration::from_millis(20));
        let task = core.spawn(core.downgrade().keep_presence(client, keeper));

        let deadline = Instant::now() + Duration::from_secs(60);
        while server.presences().len() < 5 {
            assert!(Instant::now() < deadline, "{:?}", server.presences());
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(server.presences().iter().all(|state| state == "online"));

        // The account is no longer the one on screen.
        let handle = core.clone();
        wait(core.run(async move { handle.apply_on_screen(false).await })).unwrap();
        assert_eq!(server.presences().last().unwrap(), "offline");
        let told = server.presences().len();
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(server.presences().len(), told, "offline needs no reminder");
        task.abort();
        quit(core);
    }
}
