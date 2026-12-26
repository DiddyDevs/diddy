#![cfg_attr(target_family = "wasm", allow(dead_code, unused_imports))]
//! Finding the homeserver for a sign-in, with a plain error when nothing
//! answers. The SDK reports an unreachable server with the request URL and the
//! socket error ("error sending request for url (http://…/.well-known/…)"),
//! and only after its retries; the login form shows "Could not connect to
//! host:port." instead, and right away when the server is on this machine.

use std::fmt;
use std::io;
use std::net::IpAddr;
use std::time::Duration;

use anyhow::{Result, anyhow};
use matrix_sdk::{Client, ClientBuildError, ClientBuilder, HttpError};
#[cfg(not(target_family = "wasm"))]
use tokio::net::TcpStream;

/// Windows answers a closed port on loopback after about two seconds of
/// retries; Linux and macOS at once.
const LOOPBACK_PROBE_TIMEOUT: Duration = Duration::from_secs(5);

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
    builder.build().await.map_err(|err| {
        if is_connection_failure(&err) {
            anyhow!(could_not_connect(address.as_ref()))
        } else {
            anyhow::Error::new(err).context("homeserver not found")
        }
    })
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

/// The host and port the lookup connects to first, as the SDK derives them
/// from what the user typed: no scheme means HTTPS, and a path is ignored.
#[derive(Clone, Debug, PartialEq, Eq)]
struct ServerAddress {
    host: String,
    port: u16,
}

impl ServerAddress {
    fn parse(input: &str) -> Option<Self> {
        let input = input.trim();
        let lower = input.to_ascii_lowercase();
        let (rest, default_port) = if lower.starts_with("http://") {
            (&input["http://".len()..], 80)
        } else if lower.starts_with("https://") {
            (&input["https://".len()..], 443)
        } else {
            (input, 443)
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
        };
        assert!(refuses_connection(&closed).await);

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let open = ServerAddress {
            host: "127.0.0.1".into(),
            port: listener.local_addr().unwrap().port(),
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
}

#[cfg(target_family = "wasm")]
pub(super) async fn build(builder: ClientBuilder, _: &str) -> Result<Client> {
    builder.build().await.map_err(crate::tasks::error)
}
