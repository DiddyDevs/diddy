#![cfg_attr(target_family = "wasm", allow(dead_code, unused_imports))]
//! Finding the homeserver for a sign-in, with a plain error when nothing
//! answers. The SDK reports an unreachable server with the request URL and the
//! socket error ("error sending request for url (http://…/.well-known/…)"),
//! and only after its retries; the login form shows "Could not connect to
//! host:port." instead, and right away when the server is on this machine.
//! A server without encryption gets its own words: it does not answer the
//! lookup, which is encrypted, and the SDK would wait for minutes.

use std::fmt;
use std::io;
use std::net::IpAddr;
use std::time::Duration;

use anyhow::{Result, anyhow};
use matrix_sdk::config::RequestConfig;
use matrix_sdk::reqwest::Url;
use matrix_sdk::store::{StateStoreDataKey, StateStoreDataValue, SupportedVersionsResponse};
use matrix_sdk::ttl::TtlValue;
use matrix_sdk::{Client, ClientBuildError, ClientBuilder, HttpError};
#[cfg(not(target_family = "wasm"))]
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
#[cfg(not(target_family = "wasm"))]
use tokio::net::TcpStream;
use tracing::debug;
use web_time::Instant;

use super::Core;

/// Windows answers a closed port on loopback after about two seconds of
/// retries; Linux and macOS at once.
const LOOPBACK_PROBE_TIMEOUT: Duration = Duration::from_secs(5);

/// How long the encrypted lookup may still take once the server has answered
/// without encryption. One that speaks both on its port answers in time.
const ENCRYPTED_ANSWER_GRACE: Duration = Duration::from_secs(5);

/// The lookup asks up to two addresses several times and waits 30 seconds for
/// each answer. Nobody watches a spinner for that long.
const LOOKUP_TIMEOUT: Duration = Duration::from_secs(60);

/// How long signing in relies on the lookup of the login page: about as long
/// as somebody takes to find their password.
const FOUND_FOR: Duration = Duration::from_secs(10 * 60);

/// How long a homeserver found before may take to answer. After that the
/// lookup says what is wrong.
const FOUND_TIMEOUT: Duration = Duration::from_secs(5);

/// The homeserver that the last lookup found for what the user typed. The
/// login page looks it up to say what the server offers, and signing in there
/// goes to the same one without asking again.
pub(super) struct Found {
    typed: String,
    homeserver: Url,
    at: Instant,
}

impl Found {
    fn new(typed: &str, homeserver: Url, at: Instant) -> Self {
        Self {
            typed: typed.to_owned(),
            homeserver,
            at,
        }
    }

    /// Only for the very same text: `http://` in front of a name, or a port
    /// behind it, may lead to another server or give up the encryption.
    fn homeserver_for(&self, typed: &str, now: Instant) -> Option<&Url> {
        (self.typed == typed && now.saturating_duration_since(self.at) < FOUND_FOR)
            .then_some(&self.homeserver)
    }
}

impl Core {
    /// Looks the homeserver up for `typed`, also if it was found before.
    pub(super) async fn look_up_homeserver(
        &self,
        builder: ClientBuilder,
        typed: &str,
    ) -> Result<Client> {
        let client = build(builder.server_name_or_homeserver_url(typed), typed).await?;
        let found = Found::new(typed, client.homeserver(), Instant::now());
        *self
            .inner
            .found_homeserver
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(found);
        Ok(client)
    }

    /// As if a lookup of `typed` had found `homeserver`.
    #[cfg(test)]
    pub(super) fn pretend_found(&self, typed: &str, homeserver: &str) {
        let homeserver = Url::parse(homeserver).unwrap();
        let found = Found::new(typed, homeserver, Instant::now());
        *self.inner.found_homeserver.lock().unwrap() = Some(found);
    }

    /// The client to sign in with at the server the user `typed`. It goes to
    /// the homeserver found a moment ago for the same text; if that one does
    /// not answer, or nothing was found yet, the lookup decides and words the
    /// error.
    pub(super) async fn sign_in_client(
        &self,
        builder: ClientBuilder,
        typed: &str,
    ) -> Result<Client> {
        let found = self
            .inner
            .found_homeserver
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .and_then(|found| found.homeserver_for(typed, Instant::now()))
            .cloned();
        if let Some(found) = found
            && let Some(client) = build_found(builder.clone(), &found).await
        {
            return Ok(client);
        }
        let client = self.look_up_homeserver(builder, typed).await?;
        if let Err(err) = keep_versions(&client).await {
            debug!("the homeserver did not say what it speaks: {err:#}");
        }
        Ok(client)
    }
}

/// Builds the client for a `homeserver` found before. `None` if it does not
/// answer.
async fn build_found(builder: ClientBuilder, homeserver: &Url) -> Option<Client> {
    let answer = async {
        let client = builder
            .homeserver_url(homeserver)
            .build()
            .await
            .map_err(crate::tasks::error)?;
        keep_versions(&client).await?;
        anyhow::Ok(client)
    };
    match answer.await {
        Ok(client) => Some(client),
        Err(err) => {
            debug!("the homeserver found before does not answer: {err:#}");
            None
        }
    }
}

/// Asks the homeserver once what it speaks. As long as nobody is signed in,
/// the SDK would ask before each request.
///
/// Users may be told more than strangers, so [`forget_versions`] has to follow
/// once somebody is signed in.
async fn keep_versions(client: &Client) -> Result<()> {
    let once = RequestConfig::new().disable_retry().timeout(FOUND_TIMEOUT);
    let answer = client
        .fetch_server_versions(Some(once))
        .await
        .map_err(crate::tasks::error)?;
    let versions = SupportedVersionsResponse {
        versions: answer.versions,
        unstable_features: answer.unstable_features,
    };
    client
        .state_store()
        .set_kv_data(
            StateStoreDataKey::SupportedVersions,
            StateStoreDataValue::SupportedVersions(TtlValue::new(versions)),
        )
        .await
        .map_err(crate::tasks::error)
}

/// Has the SDK ask again what the homeserver speaks, now as the user.
pub(super) async fn forget_versions(client: &Client) {
    if let Err(err) = client.reset_supported_versions().await {
        debug!("forgetting what the homeserver speaks failed: {err:#}");
    }
}

/// Builds the client, which looks the homeserver up. `homeserver` is what the
/// user typed, a server name or a URL.
#[cfg(not(target_family = "wasm"))]
pub(super) async fn build(builder: ClientBuilder, homeserver: &str) -> Result<Client> {
    let address = ServerAddress::parse(homeserver);
    // Nothing on this machine can be behind a proxy or a slow network, so a
    // refused connection there is final: no store, no lookups, no retries.
    if let Some(address) = address.as_ref().filter(|address| address.is_loopback())
        && refuses_connection(address).await
    {
        return Err(anyhow!(could_not_connect(Some(address))));
    }
    let mut lookup = std::pin::pin!(crate::tasks::time::timeout(LOOKUP_TIMEOUT, builder.build()));
    let result = tokio::select! {
        result = &mut lookup => result,
        true = answers_unencrypted(address.as_ref()) => {
            match crate::tasks::time::timeout(ENCRYPTED_ANSWER_GRACE, lookup).await {
                Ok(Ok(Ok(client))) => return Ok(client),
                _ => return Err(anyhow!(not_encrypted(address.as_ref()))),
            }
        }
    };
    match result {
        Ok(Ok(client)) => Ok(client),
        Ok(Err(err)) if !is_connection_failure(&err) => {
            Err(anyhow::Error::new(err).context("homeserver not found"))
        }
        Ok(Err(_)) | Err(_) => Err(anyhow!(could_not_connect(address.as_ref()))),
    }
}

#[cfg(not(target_family = "wasm"))]
async fn refuses_connection(address: &ServerAddress) -> bool {
    let connect = TcpStream::connect((address.host.as_str(), address.port));
    match crate::tasks::time::timeout(LOOPBACK_PROBE_TIMEOUT, connect).await {
        Ok(Err(err)) => err.kind() == io::ErrorKind::ConnectionRefused,
        // Something listens, or the answer is too slow to be sure: the lookup
        // decides.
        Ok(Ok(_)) | Err(_) => false,
    }
}

/// Whether a Matrix server answers in the clear at an `address` that the
/// lookup asks with encryption. Not on port 443, where nobody expects that.
#[cfg(not(target_family = "wasm"))]
async fn answers_unencrypted(address: Option<&ServerAddress>) -> bool {
    let Some(address) = address.filter(|address| address.encrypted && address.port != 443) else {
        return false;
    };
    let ask = async {
        let mut stream = TcpStream::connect((address.host.as_str(), address.port)).await?;
        let request = format!(
            "GET /_matrix/client/versions HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n\r\n"
        );
        stream.write_all(request.as_bytes()).await?;
        let mut status = [0; STATUS_LINE];
        stream.read_exact(&mut status).await?;
        io::Result::Ok(status)
    };
    ask.await.is_ok_and(|status| is_http_ok(&status))
}

/// As much of an answer as tells its status: `HTTP/1.1 200`.
const STATUS_LINE: usize = 12;

/// A server that expects encryption answers a request in the clear with an
/// error, or with something that is not HTTP.
fn is_http_ok(status_line: &[u8]) -> bool {
    status_line.starts_with(b"HTTP/1.") && status_line.ends_with(b" 200")
}

/// The server could not be reached at all, as opposed to answering with
/// something that is not a homeserver.
#[cfg(not(target_family = "wasm"))]
fn is_connection_failure(err: &ClientBuildError) -> bool {
    matches!(
        err,
        ClientBuildError::Http(HttpError::Reqwest(err)) if err.is_connect() || err.is_timeout()
    )
}

/// The error the login form shows for a server that cannot be reached.
fn could_not_connect(address: Option<&ServerAddress>) -> String {
    match address {
        Some(address) => diddy_i18n::t!("Could not connect to {{address}}.", address = address),
        None => diddy_i18n::t!("Could not connect to the homeserver.").to_owned(),
    }
}

/// The error the login form shows for a server without encryption. Nothing is
/// sent to it unless the user asks for that.
fn not_encrypted(address: Option<&ServerAddress>) -> String {
    match address {
        Some(address) => diddy_i18n::t!(
            "{{address}} does not encrypt connections. Enter http://{{address}} to use it anyway.",
            address = address
        ),
        None => could_not_connect(None),
    }
}

/// The host and port the lookup connects to first, as the SDK derives them
/// from what the user typed: no scheme means HTTPS, and a path is ignored.
#[derive(Clone, Debug, PartialEq, Eq)]
struct ServerAddress {
    host: String,
    port: u16,
    encrypted: bool,
}

impl ServerAddress {
    fn parse(input: &str) -> Option<Self> {
        let input = input.trim();
        let lower = input.to_ascii_lowercase();
        let (rest, default_port, encrypted) = if lower.starts_with("http://") {
            (&input["http://".len()..], 80, false)
        } else if lower.starts_with("https://") {
            (&input["https://".len()..], 443, true)
        } else {
            (input, 443, true)
        };
        let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
        let (host, port) = if let Some(bracketed) = authority.strip_prefix('[') {
            // IPv6: `[::1]` or `[::1]:8008`.
            let (host, after) = bracketed.split_once(']')?;
            let port = match after {
                "" => None,
                after => Some(after.strip_prefix(':')?),
            };
            (host, port)
        } else {
            match authority.split_once(':') {
                Some((host, port)) => (host, Some(port)),
                None => (authority, None),
            }
        };
        if host.is_empty() {
            return None;
        }
        let port = match port {
            Some(port) => port.parse().ok().filter(|port| *port != 0)?,
            None => default_port,
        };
        Some(Self {
            host: host.to_owned(),
            port,
            encrypted,
        })
    }

    fn is_loopback(&self) -> bool {
        let host = self.host.to_ascii_lowercase();
        host == "localhost"
            || host.ends_with(".localhost")
            || host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
    }
}

impl fmt::Display for ServerAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.host.contains(':') {
            write!(f, "[{}]:{}", self.host, self.port)
        } else {
            write!(f, "{}:{}", self.host, self.port)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn address(input: &str) -> Option<String> {
        ServerAddress::parse(input).map(|address| address.to_string())
    }

    #[test]
    fn a_server_name_without_scheme_or_port_is_https() {
        assert_eq!(address("matrix.org").as_deref(), Some("matrix.org:443"));
        assert_eq!(address("  matrix.org  ").as_deref(), Some("matrix.org:443"));
    }

    #[test]
    fn the_scheme_sets_the_default_port() {
        assert_eq!(
            address("http://example.org").as_deref(),
            Some("example.org:80")
        );
        assert_eq!(
            address("HTTPS://example.org").as_deref(),
            Some("example.org:443")
        );
    }

    #[test]
    fn an_explicit_port_wins_and_the_path_is_dropped() {
        assert_eq!(
            address("http://127.0.0.1:8699/").as_deref(),
            Some("127.0.0.1:8699")
        );
        assert_eq!(address("127.0.0.1:8699").as_deref(), Some("127.0.0.1:8699"));
        assert_eq!(
            address("https://matrix.example.org:8448/_matrix?x#y").as_deref(),
            Some("matrix.example.org:8448")
        );
    }

    #[test]
    fn ipv6_hosts_keep_their_brackets() {
        assert_eq!(address("[::1]:8008").as_deref(), Some("[::1]:8008"));
        assert_eq!(address("http://[::1]").as_deref(), Some("[::1]:80"));
    }

    #[test]
    fn nonsense_has_no_address() {
        assert_eq!(address(""), None);
        assert_eq!(address("https://"), None);
        assert_eq!(address("example.org:http"), None);
        assert_eq!(address("example.org:0"), None);
        assert_eq!(address("example.org:99999"), None);
        assert_eq!(address("::1"), None);
        assert_eq!(address("[::1"), None);
        assert_eq!(address("[::1]8008"), None);
    }

    #[test]
    fn loopback_hosts() {
        for input in [
            "localhost:8008",
            "LOCALHOST",
            "matrix.localhost",
            "127.0.0.1",
            "127.8.0.1",
            "[::1]",
        ] {
            assert!(
                ServerAddress::parse(input).unwrap().is_loopback(),
                "{input}"
            );
        }
        for input in [
            "matrix.org",
            "192.168.1.2",
            "localhost.example.org",
            "[::2]",
        ] {
            assert!(
                !ServerAddress::parse(input).unwrap().is_loopback(),
                "{input}"
            );
        }
    }

    #[test]
    fn the_error_names_host_and_port_but_no_url() {
        let address = ServerAddress::parse("http://127.0.0.1:8699").unwrap();
        assert_eq!(
            could_not_connect(Some(&address)),
            "Could not connect to 127.0.0.1:8699."
        );
        assert_eq!(
            could_not_connect(None),
            "Could not connect to the homeserver."
        );
    }

    #[test]
    fn only_the_same_text_leads_to_the_homeserver_found_for_it() {
        let homeserver = Url::parse("https://matrix-client.example.org").unwrap();
        let at = Instant::now();
        let found = Found::new("example.org", homeserver.clone(), at);
        assert_eq!(found.homeserver_for("example.org", at), Some(&homeserver));
        for other in [
            "http://example.org",
            "https://example.org",
            "example.org:8448",
            "example.org/",
            "Example.org",
            "example.or",
            "",
        ] {
            assert_eq!(found.homeserver_for(other, at), None, "{other}");
        }
    }

    #[test]
    fn the_homeserver_found_is_looked_up_again_after_a_while() {
        let homeserver = Url::parse("https://matrix-client.example.org").unwrap();
        let at = Instant::now();
        let found = Found::new("example.org", homeserver, at);
        let soon = at + FOUND_FOR - Duration::from_secs(1);
        assert!(found.homeserver_for("example.org", soon).is_some());
        assert!(
            found
                .homeserver_for("example.org", at + FOUND_FOR)
                .is_none()
        );
    }

    /// A port that was free a moment ago: nothing listens there.
    async fn closed_port() -> u16 {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        listener.local_addr().unwrap().port()
    }

    #[tokio::test]
    async fn a_closed_local_port_refuses_and_an_open_one_does_not() {
        let closed = ServerAddress {
            host: "127.0.0.1".into(),
            port: closed_port().await,
            encrypted: true,
        };
        assert!(refuses_connection(&closed).await);

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let open = ServerAddress {
            host: "127.0.0.1".into(),
            port: listener.local_addr().unwrap().port(),
            encrypted: true,
        };
        assert!(!refuses_connection(&open).await);
    }

    #[allow(clippy::disallowed_methods)]
    #[tokio::test]
    async fn a_local_server_that_is_not_running_fails_at_once_and_plainly() {
        let port = closed_port().await;
        let homeserver = format!("http://127.0.0.1:{port}");
        let builder = Client::builder().server_name_or_homeserver_url(&homeserver);
        let started = std::time::Instant::now();
        let err = build(builder, &homeserver).await.unwrap_err();
        assert_eq!(
            format!("{err:#}"),
            format!("Could not connect to 127.0.0.1:{port}.")
        );
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn only_a_server_in_the_clear_answers_with_ok() {
        assert!(is_http_ok(b"HTTP/1.1 200"));
        assert!(is_http_ok(b"HTTP/1.0 200"));
        // nginx and others say so when they expect encryption.
        assert!(!is_http_ok(b"HTTP/1.1 400"));
        assert!(!is_http_ok(b"HTTP/1.1 301"));
        // A TLS alert.
        assert!(!is_http_ok(b"\x15\x03\x01\x00\x02\x02\x16"));
        assert!(!is_http_ok(b""));
    }

    /// As Synapse does, which waits for the end of a line that never comes.
    #[allow(clippy::disallowed_methods)]
    #[tokio::test]
    async fn a_server_without_encryption_says_what_to_enter() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let mut waiting = Vec::new();
            loop {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut start = [0; 4];
                // Nothing comes from the look whether the port is open.
                if stream.read_exact(&mut start).await.is_ok() && &start == b"GET " {
                    let answer = b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n";
                    stream.write_all(answer).await.unwrap();
                }
                waiting.push(stream);
            }
        });
        let homeserver = format!("127.0.0.1:{port}");
        let builder = Client::builder().server_name_or_homeserver_url(&homeserver);
        let err = build(builder, &homeserver).await.unwrap_err();
        assert_eq!(
            format!("{err:#}"),
            format!(
                "{homeserver} does not encrypt connections. \
                 Enter http://{homeserver} to use it anyway."
            )
        );
    }

    #[tokio::test]
    async fn only_encrypted_lookups_are_checked() {
        for input in ["http://127.0.0.1:1", "127.0.0.1", "https://127.0.0.1:443"] {
            assert!(!answers_unencrypted(ServerAddress::parse(input).as_ref()).await);
        }
        assert!(!answers_unencrypted(None).await);
    }
}

#[cfg(target_family = "wasm")]
pub(super) async fn build(builder: ClientBuilder, _: &str) -> Result<Client> {
    builder.build().await.map_err(crate::tasks::error)
}
