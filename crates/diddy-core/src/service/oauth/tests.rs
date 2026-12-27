//! The browser login against a mock homeserver and issuer on the loopback
//! interface. The mock behaves like the Matrix Authentication Service where it
//! matters: access tokens expire and every refresh replaces the refresh token.
//! It also answers a password login and Matrix's own `/refresh`, for the
//! tests of an expired session.
//!
//! Token revocation is not covered: the `oauth2` crate refuses to send it to
//! a plain `http` endpoint, which is all the mock has.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use matrix_sdk::reqwest::Url;
use serde_json::{Value, json};

use super::*;
use crate::AppPaths;

#[test]
fn refusals_prefer_the_issuers_description() {
    assert_eq!(
        refusal("invalid_request", Some("Unknown client")),
        "The server refused to sign you in: Unknown client"
    );
    assert_eq!(
        refusal("server_error", None),
        "The server refused to sign you in (server_error)."
    );
    assert_eq!(
        refusal("server_error", Some("")),
        "The server refused to sign you in (server_error)."
    );
}

#[test]
fn sign_up_restore_with_rotated_tokens_and_log_out() {
    let server = MockServer::start();
    let dir = tempfile::tempdir().unwrap();
    let paths = AppPaths::in_dir(dir.path());

    let (core, _events) = Core::new(paths.clone()).unwrap();
    let options = wait(core.login_options(server.url.clone())).unwrap();
    assert!(options.oauth && options.oauth_registration && !options.password);
    assert!(options.registers_in_browser());

    let authorization = wait(core.oauth_begin(server.request(true)))
        .unwrap()
        .expect("not cancelled");
    let query = query_of(&authorization.url);
    assert_eq!(query["prompt"], "create");
    assert_eq!(query["client_id"], "mock-client");
    assert_eq!(query["code_challenge_method"], "S256");
    let browser = redirect(&query, "code=the-code");
    assert!(wait(core.oauth_complete()).unwrap());
    drop(browser);
    assert_eq!(
        wait(core.account_management_url()).unwrap(),
        Some(format!("{}/account", server.url))
    );
    quit(core);

    // Two restarts, each with an access token that expired meanwhile. The
    // second one only works if the refresh token from the first was saved.
    // `restore()` does not block on network requests, so drive one
    // authenticated call and wait for the refresh to be persisted before
    // quitting.
    let refresh_after_restore = |core: &Core| {
        let handle = core.clone();
        wait(core.run(async move {
            let client = handle.client().await?;
            let mut refreshed = handle.inner.token_refreshes.subscribe();
            client.whoami().await?;
            // Wait for `TokensRefreshed` (emitted after `save_session` writes
            // the rotated token to disk, just before the SDK releases its
            // internal refresh lock), and wait for the startup presence task to
            // settle so neither races with the next `expire_access_token()`.
            if *refreshed.borrow() == 0 {
                crate::tasks::time::timeout(Duration::from_secs(60), refreshed.changed())
                    .await
                    .context("timed out waiting for TokensRefreshed")??;
            }
            let _publish = handle.inner.presence_publish.lock().await;
            // Let the SDK's spawned refresh task drop its lock guard right
            // after broadcasting `TokensRefreshed`.
            crate::tasks::time::sleep(Duration::from_millis(50)).await;
            Ok(())
        }))
        .unwrap();
    };

    server.expire_access_token_after_quit();
    let (core, _events) = Core::new(paths.clone()).unwrap();
    assert!(wait(core.restore()).unwrap());
    refresh_after_restore(&core);
    let first = server.refreshes();
    assert!(first >= 1);
    quit(core);

    server.expire_access_token_after_quit();
    let (core, _events) = Core::new(paths.clone()).unwrap();
    assert!(wait(core.restore()).unwrap());
    refresh_after_restore(&core);
    let second = server.refreshes();
    assert!(second > first);

    // Hold one request until the others have refreshed. Its late 401
    // must reuse the replacement rather than invalidating it yet again.
    let (arrived, release) = server.hold_next_whoami();
    let handle = core.clone();
    let delayed = core.run(async move {
        let client = handle.client().await?;
        let mut changes = client.subscribe_to_session_changes();
        client.whoami().await?;
        // Sync may own the refresh. Requests can already use the new token
        // while the SDK is still saving it under the refresh lock. Don't
        // expire it a second time for logout until that save has finished.
        assert!(matches!(
            changes.recv().await?,
            matrix_sdk::SessionChange::TokensRefreshed
        ));
        Ok(())
    });
    arrived.recv_timeout(Duration::from_secs(30)).unwrap();
    server.expire_access_token();
    send_concurrent_requests(&core, 8);
    let third = server.refreshes();
    assert_eq!(third, second + 1);
    release.send(()).unwrap();
    wait(delayed).unwrap();
    assert_eq!(
        server.refreshes(),
        third,
        "a late 401 must not rotate again"
    );

    // The access token expired since the last request. Logging out has to
    // get a live one to revoke, or the session stays signed in at the issuer.
    // The revocation itself fails here (see the top of this file), so the
    // session is kept and removing it from this device is left to the user.
    server.expire_access_token();
    wait(core.logout()).unwrap_err();
    assert!(server.refreshes() > third);
    assert!(paths.session_file().exists());
    // The next user of this account must not find what this one has written.
    std::fs::write(paths.drafts_file(), "{}").unwrap();
    std::fs::write(paths.presence_file(), "{}").unwrap();
    wait(core.logout_locally()).unwrap();
    assert!(!paths.session_file().exists());
    assert!(!paths.drafts_file().exists());
    assert!(!paths.presence_file().exists());
}

#[test]
fn declined_and_cancelled_logins_leave_nothing_behind() {
    let server = MockServer::start();
    let dir = tempfile::tempdir().unwrap();
    let paths = AppPaths::in_dir(dir.path());
    let (core, _events) = Core::new(paths.clone()).unwrap();

    let authorization = wait(core.oauth_begin(server.request(false)))
        .unwrap()
        .expect("not cancelled");
    let query = query_of(&authorization.url);
    assert!(!query.contains_key("prompt"));
    let browser = redirect(&query, "error=access_denied");
    let error = wait(core.oauth_complete()).unwrap_err();
    assert_eq!(error.to_string(), "Signing in was declined in the browser.");
    drop(browser);

    // Cancel while the login is still being prepared.
    let begin = core.oauth_begin(server.request(false));
    let cancel = core.oauth_cancel();
    assert!(wait(begin).unwrap().is_none());
    wait(cancel).unwrap();
    assert!(!wait(core.oauth_complete()).unwrap());

    // Cancel while waiting for the browser.
    wait(core.oauth_begin(server.request(false)))
        .unwrap()
        .expect("not cancelled");
    let complete = core.oauth_complete();
    wait(core.oauth_cancel()).unwrap();
    assert!(!wait(complete).unwrap());

    assert!(!paths.session_file().exists());
    // Removal retries in the background until the dropped clients have let go
    // of their files (Windows cannot delete open files).
    let count = || std::fs::read_dir(paths.stores_dir()).unwrap().count();
    let deadline = web_time::Instant::now() + Duration::from_secs(10);
    while count() > 0 && web_time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(count(), 0, "abandoned logins delete their stores");
}

#[test]
fn the_client_is_registered_once_per_issuer() {
    let server = MockServer::start();
    let dir = tempfile::tempdir().unwrap();
    let (core, _events) = Core::new(AppPaths::in_dir(dir.path())).unwrap();

    for _ in 0..2 {
        wait(core.oauth_begin(server.request(false)))
            .unwrap()
            .expect("not cancelled");
    }
    assert_eq!(server.state().registrations, 1);
}

const WELL_KNOWN: &str = "/.well-known/matrix/client";
const VERSIONS: &str = "/_matrix/client/versions";
const METADATA: &str = "/_matrix/client/v1/auth_metadata";
const LOGIN: &str = "/_matrix/client/v3/login";

#[test]
fn what_a_server_offers_is_asked_at_once() {
    let server = MockServer::start();
    server.answer_together(&[METADATA, LOGIN]);
    let dir = tempfile::tempdir().unwrap();
    let (core, _events) = Core::new(AppPaths::in_dir(dir.path())).unwrap();
    let options = wait(core.login_options(server.url.clone())).unwrap();
    // The mock lists no way to sign in there.
    assert!(options.oauth && !options.password, "{options:?}");
}

#[test]
fn signing_in_goes_where_the_login_page_has_looked() {
    let server = MockServer::start();
    let dir = tempfile::tempdir().unwrap();
    let (core, _events) = Core::new(AppPaths::in_dir(dir.path())).unwrap();
    let begin = |homeserver: String| {
        server.take_requests();
        wait(core.oauth_begin(OAuthLoginRequest {
            homeserver,
            create_account: false,
        }))
        .unwrap()
        .expect("not cancelled");
        server.take_requests()
    };

    wait(core.login_options(server.url.clone())).unwrap();
    assert_eq!(
        begin(server.url.clone()),
        [VERSIONS, METADATA, "/oauth/register"]
    );
    // The mock is its own issuer, so an id kept for it is only right as long
    // as the server still says so.
    assert_eq!(begin(server.url.clone()), [VERSIONS, METADATA, METADATA]);

    // Another text is another server until it was looked up.
    let other = format!("{}/", server.url);
    assert_eq!(begin(other.clone())[0], WELL_KNOWN);
    assert_eq!(begin(other)[0], VERSIONS);
}

#[test]
fn a_password_goes_where_the_login_page_has_looked() {
    let server = MockServer::start();
    let dir = tempfile::tempdir().unwrap();
    let (core, _events) = Core::new(AppPaths::in_dir(dir.path())).unwrap();
    wait(core.login_options(server.url.clone())).unwrap();
    server.take_requests();
    wait(core.login(LoginRequest {
        homeserver: server.url.clone(),
        username: "alice".to_owned(),
        password: "secret".to_owned(),
    }))
    .unwrap();
    let asked = server.take_requests();
    assert_eq!(asked[..2], [VERSIONS, LOGIN]);
    // What the server speaks was asked by a stranger. The user asks again.
    let handle = core.clone();
    wait(core.run(async move {
        let client = handle.client().await?;
        client.supported_versions().await?;
        Ok(())
    }))
    .unwrap();
    let asked = [&asked[2..], &server.take_requests()].concat();
    assert!(asked.iter().any(|path| path == VERSIONS), "{asked:?}");
    quit(core);
}

/// The homeserver may go between the look of the login page and the sign-in.
#[test]
fn a_server_that_is_gone_is_looked_up_for_the_error() {
    let port = {
        let server = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        server.local_addr().unwrap().port()
    };
    let server = MockServer::start();
    let dir = tempfile::tempdir().unwrap();
    let (core, _events) = Core::new(AppPaths::in_dir(dir.path())).unwrap();
    let gone = format!("http://127.0.0.1:{port}");

    // The server has moved: the text leads to the new place.
    core.pretend_found(&server.url, &gone);
    wait(core.oauth_begin(server.request(false)))
        .unwrap()
        .expect("not cancelled");
    assert_eq!(server.take_requests()[0], WELL_KNOWN);

    // It is gone for good: the lookup says so.
    core.pretend_found(&gone, &gone);
    let login = core.login(LoginRequest {
        homeserver: gone,
        username: "alice".to_owned(),
        password: "secret".to_owned(),
    });
    let err = wait(login).unwrap_err();
    assert_eq!(
        format!("{err:#}"),
        format!("Could not connect to 127.0.0.1:{port}.")
    );
}

// ---- helpers -----------------------------------------------------------------

/// Drives a core command to its end, but never hangs the test run. The limit
/// is generous because opening an encrypted store takes many seconds when the
/// dependencies are not optimised.
pub(in crate::service) fn wait<T>(command: CoreFuture<T>) -> Result<T> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            crate::tasks::time::timeout(Duration::from_secs(5 * 60), command)
                .await
                .context("the command did not finish")?
        })
}

/// What quitting the app does: this core stops talking to the server, lets go
/// of the store, and the session stays on disk.
pub(in crate::service) fn quit(core: Core) {
    let handle = core.clone();
    wait(core.run(async move {
        if let Some(active) = handle.inner.active.lock().await.take() {
            active.sync_control.stop().await;
            for task in active.tasks {
                task.abort();
            }
        }
        handle.reset_encryption();
        Ok(())
    }))
    .unwrap();
}

/// Sends `count` requests at once, from the client the core is signed in with.
fn send_concurrent_requests(core: &Core, count: usize) {
    let handle = core.clone();
    wait(core.run(async move {
        let client = handle.client().await?;
        let results = futures_util::future::join_all((0..count).map(|_| client.whoami())).await;
        for result in results {
            result?;
        }
        Ok(())
    }))
    .unwrap();
}

pub(in crate::service) fn query_of(url: &str) -> HashMap<String, String> {
    Url::parse(url)
        .unwrap()
        .query_pairs()
        .into_owned()
        .collect()
}

/// Plays the browser coming back from the issuer. The connection waits in the
/// listener's backlog until `oauth_complete` accepts it.
pub(in crate::service) fn redirect(
    authorization: &HashMap<String, String>,
    answer: &str,
) -> TcpStream {
    let target = Url::parse(&authorization["redirect_uri"]).unwrap();
    let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, target.port().unwrap())).unwrap();
    let state = &authorization["state"];
    write!(
        stream,
        "GET /?{answer}&state={state} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n"
    )
    .unwrap();
    stream
}

// ---- the mock server ---------------------------------------------------------

#[derive(Default)]
struct ServerState {
    /// When the last request came in.
    last_request: Option<web_time::Instant>,
    /// The paths asked for, in order.
    requests: Vec<String>,
    /// These get no answer before each of them was asked for.
    together: &'static [&'static str],
    /// The requests it picks, as `GET /path`, get no answer.
    unanswered: Option<fn(&str) -> bool>,
    registrations: u32,
    /// Number of the valid token pair; 0 before anybody signed in.
    generation: u32,
    access_expired: bool,
    /// The server has ended the session: no token of it works any more.
    revoked: bool,
    refreshed_with: Vec<String>,
    /// Sync requests so far. All of them fail: the mock has no sync.
    syncs: usize,
    /// Every presence the user was set to, in order.
    presences: Vec<String>,
    hold_whoami: Option<(mpsc::Sender<()>, mpsc::Receiver<()>)>,
    /// What every media download gets; the last byte only once released.
    media: Option<(Vec<u8>, mpsc::Receiver<()>)>,
}

pub(in crate::service) struct MockServer {
    pub(in crate::service) url: String,
    state: Arc<Mutex<ServerState>>,
}

impl MockServer {
    pub(in crate::service) fn start() -> Self {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let state = Arc::new(Mutex::new(ServerState::default()));
        let (base, shared) = (url.clone(), state.clone());
        // Runs until the test process exits.
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let (base, state) = (base.clone(), shared.clone());
                std::thread::spawn(move || serve(stream, &base, &state));
            }
        });
        Self { url, state }
    }

    pub(in crate::service) fn request(&self, create_account: bool) -> OAuthLoginRequest {
        OAuthLoginRequest {
            homeserver: self.url.clone(),
            create_account,
        }
    }

    /// The paths asked for since the last time.
    fn take_requests(&self) -> Vec<String> {
        std::mem::take(&mut self.state().requests)
    }

    /// Whoever asks for `paths` one after the other gets no answer at all.
    fn answer_together(&self, paths: &'static [&'static str]) {
        self.state().together = paths;
    }

    /// The server falls silent for the requests that `picked` picks.
    pub(in crate::service) fn leave_unanswered(&self, picked: fn(&str) -> bool) {
        self.state().unanswered = Some(picked);
    }

    fn state(&self) -> std::sync::MutexGuard<'_, ServerState> {
        self.state.lock().unwrap()
    }

    /// Serves `bytes` to the next media download, and keeps the last one back
    /// until the returned sender is used (or dropped).
    pub(in crate::service) fn serve_media(&self, bytes: Vec<u8>) -> mpsc::Sender<()> {
        let (release, resume) = mpsc::channel();
        self.state().media = Some((bytes, resume));
        release
    }

    fn hold_next_whoami(&self) -> (mpsc::Receiver<()>, mpsc::Sender<()>) {
        let (notify, arrived) = mpsc::channel();
        let (release, resume) = mpsc::channel();
        self.state().hold_whoami = Some((notify, resume));
        (arrived, release)
    }

    /// Ends the session: the access and the refresh token are both refused.
    pub(in crate::service) fn revoke(&self) {
        self.state().revoked = true;
    }

    /// How often a refresh was asked for, refused or not.
    pub(in crate::service) fn refresh_attempts(&self) -> usize {
        self.state().refreshed_with.len()
    }

    /// How often a sync was asked for.
    pub(in crate::service) fn sync_requests(&self) -> usize {
        self.state().syncs
    }

    pub(in crate::service) fn presences(&self) -> Vec<String> {
        self.state().presences.clone()
    }

    fn expire_access_token(&self) {
        self.state().access_expired = true;
    }

    fn expire_access_token_after_quit(&self) {
        const QUIET: Duration = Duration::from_secs(1);
        let deadline = web_time::Instant::now() + Duration::from_secs(60);
        loop {
            let last = self.state().last_request;
            let idle = last.is_none_or(|last| last.elapsed() >= QUIET);
            if idle || web_time::Instant::now() >= deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        self.expire_access_token();
    }

    /// How often the tokens were refreshed. Fails the test if any refresh
    /// used something else than the token the one before it returned.
    fn refreshes(&self) -> usize {
        let used = self.state().refreshed_with.clone();
        for (index, token) in used.iter().enumerate() {
            assert_eq!(token, &format!("refresh-{}", index + 1), "{used:?}");
        }
        used.len()
    }
}

fn serve(stream: TcpStream, base: &str, state: &Mutex<ServerState>) -> Option<()> {
    let mut reader = BufReader::new(stream);
    let mut request_line = String::new();
    reader.read_line(&mut request_line).ok()?;
    let method = request_line.split(' ').next()?.to_owned();
    let path = request_line
        .split(' ')
        .nth(1)?
        .split('?')
        .next()?
        .to_owned();
    let mut length = 0;
    let mut bearer = None;
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).ok()?;
        let Some((name, value)) = line.trim().split_once(':') else {
            break;
        };
        if name.eq_ignore_ascii_case("content-length") {
            length = value.trim().parse().ok()?;
        } else if name.eq_ignore_ascii_case("authorization") {
            bearer = value.trim().strip_prefix("Bearer ").map(str::to_owned);
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body).ok()?;

    let unanswered = {
        let mut state = state.lock().unwrap();
        state.requests.push(path.clone());
        let request = format!("{method} {path}");
        state.unanswered.is_some_and(|picked| picked(&request))
    };
    if unanswered {
        // Longer than the client waits.
        std::thread::sleep(Duration::from_secs(60));
        return None;
    }
    let deadline = web_time::Instant::now() + Duration::from_secs(20);
    while waits_for_another(&path, &state.lock().unwrap()) {
        if web_time::Instant::now() > deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(5));
    }

    if path.ends_with("/account/whoami") {
        // Release the state lock while concurrent requests are served.
        let hold = state.lock().unwrap().hold_whoami.take();
        if let Some((notify, resume)) = hold {
            notify.send(()).ok()?;
            resume.recv_timeout(Duration::from_secs(60)).ok()?;
        }
    }

    if path.contains("/media/download/") {
        let (bytes, resume) = state.lock().unwrap().media.take()?;
        let (last, start) = bytes.split_last()?;
        let stream = reader.get_mut();
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            bytes.len()
        )
        .ok()?;
        stream.write_all(start).ok()?;
        let _ = resume.recv_timeout(Duration::from_secs(5 * 60));
        return stream.write_all(&[*last]).ok();
    }

    let (status, response) = answer(&path, bearer.as_deref(), &body, base, state);
    let response = response.to_string();
    write!(
        reader.get_mut(),
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n{response}",
        response.len()
    )
    .ok()
}

fn waits_for_another(path: &str, state: &ServerState) -> bool {
    let asked = |path: &&str| state.requests.iter().any(|asked| asked == path);
    state.together.contains(&path) && !state.together.iter().all(asked)
}

fn answer(
    path: &str,
    bearer: Option<&str>,
    body: &[u8],
    base: &str,
    state: &Mutex<ServerState>,
) -> (&'static str, Value) {
    let mut state = state.lock().unwrap();
    state.last_request = Some(web_time::Instant::now());
    state.syncs += usize::from(path.ends_with("/sync"));
    let form = || query_of(&format!("http://form/?{}", String::from_utf8_lossy(body)));
    let tokens = |generation| {
        json!({
            "access_token": format!("access-{generation}"),
            "refresh_token": format!("refresh-{generation}"),
            "token_type": "Bearer",
            "expires_in": 300,
        })
    };
    match path {
        "/oauth/register" => {
            state.registrations += 1;
            ("201 Created", json!({"client_id": "mock-client"}))
        }
        "/oauth/token" => {
            let form = form();
            if form["grant_type"] == "refresh_token" {
                let used = form["refresh_token"].clone();
                let valid = used == format!("refresh-{}", state.generation) && !state.revoked;
                state.refreshed_with.push(used);
                if !valid {
                    return ("400 Bad Request", json!({"error": "invalid_grant"}));
                }
            }
            state.generation += 1;
            state.access_expired = false;
            ("200 OK", tokens(state.generation))
        }
        "/_matrix/client/versions" => (
            "200 OK",
            json!({
                "versions": ["v1.11", "v1.15"],
                "unstable_features": {"org.matrix.simplified_msc3575": true},
            }),
        ),
        "/_matrix/client/v3/login" if body.is_empty() => ("200 OK", json!({"flows": []})),
        "/_matrix/client/v3/login" => {
            state.generation += 1;
            let mut response = tokens(state.generation);
            response["user_id"] = json!("@alice:localhost");
            response["device_id"] = json!("DEVICE");
            ("200 OK", response)
        }
        "/_matrix/client/v3/refresh" => {
            let request: Value = serde_json::from_slice(body).unwrap_or_default();
            let used = request["refresh_token"].as_str().unwrap_or_default();
            let valid = used == format!("refresh-{}", state.generation) && !state.revoked;
            state.refreshed_with.push(used.to_owned());
            if !valid {
                return unknown_token("refresh token does not exist", false);
            }
            state.generation += 1;
            state.access_expired = false;
            ("200 OK", tokens(state.generation))
        }
        path if path.ends_with("/auth_metadata") => (
            "200 OK",
            json!({
                "issuer": format!("{base}/"),
                "authorization_endpoint": format!("{base}/oauth/authorize"),
                "token_endpoint": format!("{base}/oauth/token"),
                "registration_endpoint": format!("{base}/oauth/register"),
                "revocation_endpoint": format!("{base}/oauth/revoke"),
                "account_management_uri": format!("{base}/account"),
                "response_types_supported": ["code"],
                "response_modes_supported": ["query", "fragment"],
                "grant_types_supported": ["authorization_code", "refresh_token"],
                "code_challenge_methods_supported": ["S256"],
                "prompt_values_supported": ["create"],
            }),
        ),
        path => {
            let valid = format!("access-{}", state.generation);
            if bearer.is_some_and(|token| token != valid || state.access_expired || state.revoked) {
                return unknown_token("expired", !state.revoked);
            }
            if path.ends_with("/account/whoami") {
                return ("200 OK", json!({"user_id": "@alice:localhost"}));
            }
            if path.contains("/profile/") && !body.is_empty() {
                return ("200 OK", json!({}));
            }
            if path.contains("/presence/") {
                let set: Value = serde_json::from_slice(body).unwrap_or_default();
                if let Some(presence) = set["presence"].as_str() {
                    state.presences.push(presence.to_owned());
                    return ("200 OK", json!({}));
                }
                let shown = state.presences.last().map_or("offline", String::as_str);
                return ("200 OK", json!({"presence": shown}));
            }
            (
                "404 Not Found",
                json!({"errcode": "M_UNRECOGNIZED", "error": "not mocked"}),
            )
        }
    }
}

fn unknown_token(error: &str, soft_logout: bool) -> (&'static str, Value) {
    (
        "401 Unauthorized",
        json!({"errcode": "M_UNKNOWN_TOKEN", "error": error, "soft_logout": soft_logout}),
    )
}
