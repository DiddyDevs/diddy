//! The browser login against a mock homeserver and issuer on the loopback
//! interface. The mock behaves like the Matrix Authentication Service where it
//! matters: access tokens expire and every refresh replaces the refresh token.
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
    let refresh_after_restore = |core: &Core, previous_refresh: Option<String>| {
        let handle = core.clone();
        let session_file = paths.session_file();
        wait(core.run(async move {
            let client = handle.client().await?;
            let mut changes = client.subscribe_to_session_changes();
            client.whoami().await?;
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            loop {
                let saved = crate::session::load(&session_file)?
                    .and_then(|s| s.session.tokens().refresh_token.clone());
                if saved != previous_refresh {
                    return Ok(());
                }
                if std::time::Instant::now() >= deadline {
                    anyhow::bail!("rotated refresh token was not persisted in time");
                }
                let _ = tokio::time::timeout(Duration::from_millis(20), changes.recv()).await;
            }
        }))
        .unwrap();
    };

    let saved_refresh = || {
        crate::session::load(&paths.session_file())
            .unwrap()
            .and_then(|s| s.session.tokens().refresh_token.clone())
    };

    server.expire_access_token_after_quit();
    let before_first = saved_refresh();
    let (core, _events) = Core::new(paths.clone()).unwrap();
    assert!(wait(core.restore()).unwrap());
    refresh_after_restore(&core, before_first);
    let first = server.refreshes();
    assert!(first >= 1);
    quit(core);

    server.expire_access_token_after_quit();
    let before_second = saved_refresh();
    let (core, _events) = Core::new(paths.clone()).unwrap();
    assert!(wait(core.restore()).unwrap());
    refresh_after_restore(&core, before_second);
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
    wait(core.logout_locally()).unwrap();
    assert!(!paths.session_file().exists());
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
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while count() > 0 && std::time::Instant::now() < deadline {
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

// ---- helpers -----------------------------------------------------------------

/// Drives a core command to its end, but never hangs the test run. The limit
/// is generous because opening an encrypted store takes many seconds when the
/// dependencies are not optimised.
fn wait<T>(command: CoreFuture<T>) -> Result<T> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            tokio::time::timeout(Duration::from_secs(5 * 60), command)
                .await
                .context("the command did not finish")?
        })
}

/// What quitting the app does: this core stops talking to the server, lets go
/// of the store, and the session stays on disk.
fn quit(core: Core) {
    let handle = core.clone();
    wait(core.run(async move {
        if let Some(active) = handle.inner.active.lock().await.take() {
            active.sync.stop().await;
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

fn query_of(url: &str) -> HashMap<String, String> {
    Url::parse(url)
        .unwrap()
        .query_pairs()
        .into_owned()
        .collect()
}

/// Plays the browser coming back from the issuer. The connection waits in the
/// listener's backlog until `oauth_complete` accepts it.
fn redirect(authorization: &HashMap<String, String>, answer: &str) -> TcpStream {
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
    last_request: Option<std::time::Instant>,
    registrations: u32,
    /// Number of the valid token pair; 0 before anybody signed in.
    generation: u32,
    access_expired: bool,
    refreshed_with: Vec<String>,
    hold_whoami: Option<(mpsc::Sender<()>, mpsc::Receiver<()>)>,
}

struct MockServer {
    url: String,
    state: Arc<Mutex<ServerState>>,
}

impl MockServer {
    fn start() -> Self {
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

    fn request(&self, create_account: bool) -> OAuthLoginRequest {
        OAuthLoginRequest {
            homeserver: self.url.clone(),
            create_account,
        }
    }

    fn state(&self) -> std::sync::MutexGuard<'_, ServerState> {
        self.state.lock().unwrap()
    }

    fn hold_next_whoami(&self) -> (mpsc::Receiver<()>, mpsc::Sender<()>) {
        let (notify, arrived) = mpsc::channel();
        let (release, resume) = mpsc::channel();
        self.state().hold_whoami = Some((notify, resume));
        (arrived, release)
    }

    fn expire_access_token(&self) {
        self.state().access_expired = true;
    }

    /// Expires the access token of an app that was quit. Quitting ends the
    /// process in real life; here the client of the finished session may still
    /// have a request on its way, or one it is handling the answer to. Such a
    /// request would run into the expired token and refresh it with the token
    /// that the session being started is about to use too, and one of the two
    /// is turned away. So this waits until the old client is silent.
    fn expire_access_token_after_quit(&self) {
        const QUIET: Duration = Duration::from_secs(1);
        let deadline = std::time::Instant::now() + Duration::from_secs(60);
        loop {
            let last = self.state().last_request;
            let idle = last.is_none_or(|last| last.elapsed() >= QUIET);
            if idle || std::time::Instant::now() >= deadline {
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

    if path.ends_with("/account/whoami") {
        // Release the state lock while concurrent requests are served.
        let hold = state.lock().unwrap().hold_whoami.take();
        if let Some((notify, resume)) = hold {
            notify.send(()).ok()?;
            resume.recv_timeout(Duration::from_secs(60)).ok()?;
        }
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

fn answer(
    path: &str,
    bearer: Option<&str>,
    body: &[u8],
    base: &str,
    state: &Mutex<ServerState>,
) -> (&'static str, Value) {
    let mut state = state.lock().unwrap();
    state.last_request = Some(std::time::Instant::now());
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
                let valid = used == format!("refresh-{}", state.generation);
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
        "/_matrix/client/v3/login" => ("200 OK", json!({"flows": []})),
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
            if bearer.is_some_and(|token| token != valid || state.access_expired) {
                return (
                    "401 Unauthorized",
                    json!({"errcode": "M_UNKNOWN_TOKEN", "error": "expired", "soft_logout": true}),
                );
            }
            if path.ends_with("/account/whoami") {
                return ("200 OK", json!({"user_id": "@alice:localhost"}));
            }
            (
                "404 Not Found",
                json!({"errcode": "M_UNRECOGNIZED", "error": "not mocked"}),
            )
        }
    }
}
