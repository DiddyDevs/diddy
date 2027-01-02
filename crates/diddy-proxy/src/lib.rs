//! The proxy the user set, and the HTTP clients that go through it.
//!
//! Every client of the app starts at [`client`] or [`blocking_client`] (`clippy.toml` refuses
//! reqwest's own), so that none goes past the proxy. They ask for it again for every connection:
//! a change holds for clients that exist already, except on connections that are still open.
//!
//! Without a proxy of the user's the environment decides, as for other programs: `HTTPS_PROXY`,
//! `HTTP_PROXY`, `ALL_PROXY` and `NO_PROXY`.
//!
//! Calls do not go through it: LiveKit opens its connections itself, sound and video over UDP.

use std::fmt;
use std::net::IpAddr;
use std::sync::{PoisonError, RwLock};

use reqwest::Url;

/// Where SOCKS proxies listen, which a URL does not know.
const SOCKS_PORT: u16 = 1080;

/// The proxy the user set. Its address may have a password, which [`fmt::Display`] and
/// [`fmt::Debug`] leave out.
#[derive(Clone, PartialEq, Eq)]
pub struct Proxy(Url);

/// Why an address is none of a proxy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wrong {
    /// Not an address at all.
    Address,
    /// Neither HTTP nor SOCKS5.
    Kind,
}

impl Proxy {
    /// The proxy at the address as typed, `None` for an empty one. `127.0.0.1:7890` is an HTTP
    /// proxy.
    ///
    /// A SOCKS5 proxy always looks the names up (`socks5h`): where one needs a proxy, the names
    /// often lead nowhere on this side of it, and looking them up tells who is asked for.
    pub fn parse(typed: &str) -> Result<Option<Self>, Wrong> {
        let typed = typed.trim();
        if typed.is_empty() {
            return Ok(None);
        }
        let (kind, rest) = typed.split_once("://").unwrap_or(("http", typed));
        let kind = match kind.to_ascii_lowercase().as_str() {
            "http" => "http",
            "https" => "https",
            "socks" | "socks5" | "socks5h" => "socks5h",
            _ => return Err(Wrong::Kind),
        };
        let mut url = Url::parse(&format!("{kind}://{rest}")).map_err(|_| Wrong::Address)?;
        let only_an_address =
            matches!(url.path(), "" | "/") && url.query().is_none() && url.fragment().is_none();
        if !only_an_address || url.host_str().is_none_or(str::is_empty) {
            return Err(Wrong::Address);
        }
        if kind == "socks5h" && url.port().is_none() {
            url.set_port(Some(SOCKS_PORT))
                .map_err(|()| Wrong::Address)?;
        }
        Ok(Some(Self(url)))
    }

    fn host(&self) -> &str {
        self.0.host_str().unwrap_or_default()
    }
}

/// The address without the user and the password.
impl fmt::Display for Proxy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let kind = match self.0.scheme() {
            "socks5h" => "socks5",
            kind => kind,
        };
        write!(f, "{kind}://{}", self.host())?;
        match self.0.port_or_known_default() {
            Some(port) => write!(f, ":{port}"),
            None => Ok(()),
        }
    }
}

impl fmt::Debug for Proxy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Proxy({self})")
    }
}

static OWN: RwLock<Option<Proxy>> = RwLock::new(None);

/// Uses the proxy at `address`, as the settings have it, from now on. One that is no address is
/// as none: the settings only take those that are.
pub fn set(address: &str) {
    let proxy = Proxy::parse(address).ok().flatten();
    *OWN.write().unwrap_or_else(PoisonError::into_inner) = proxy;
}

/// The proxy the user set.
pub fn own() -> Option<Proxy> {
    OWN.read().unwrap_or_else(PoisonError::into_inner).clone()
}

/// Whether `host` is this computer, which no proxy can reach for us.
#[cfg_attr(target_family = "wasm", allow(dead_code))]
fn is_this_computer(host: &str) -> bool {
    let host = host.trim_start_matches('[').trim_end_matches(']');
    host.eq_ignore_ascii_case("localhost")
        || host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

#[cfg(target_family = "wasm")]
#[allow(clippy::disallowed_methods)]
pub fn client() -> reqwest::ClientBuilder {
    reqwest::Client::builder()
}

#[cfg(not(target_family = "wasm"))]
pub use native::{blocking_client, client, in_use, is_proxy_host};

#[cfg(not(target_family = "wasm"))]
mod native {
    use reqwest::{NoProxy, Url};

    use super::{Proxy, is_this_computer, own};

    /// A client for what the app asks of others.
    #[allow(clippy::disallowed_methods)]
    pub fn client() -> reqwest::ClientBuilder {
        proxies()
            .into_iter()
            .fold(reqwest::Client::builder(), |client, proxy| {
                client.proxy(proxy)
            })
    }

    /// As [`client`], for a thread that may wait.
    #[allow(clippy::disallowed_methods)]
    pub fn blocking_client() -> reqwest::blocking::ClientBuilder {
        proxies()
            .into_iter()
            .fold(reqwest::blocking::Client::builder(), |client, proxy| {
                client.proxy(proxy)
            })
    }

    /// The proxies a client asks in this order. Naming any turns off reqwest's own look at the
    /// environment, so what it says comes after the user's.
    fn proxies() -> Vec<reqwest::Proxy> {
        let own = reqwest::Proxy::custom(|url| own_for(url).map(|proxy| proxy.0));
        let [http, https] = from_environment();
        let environment = [
            http.map(|proxy| reqwest::Proxy::http(proxy.0)),
            https.map(|proxy| reqwest::Proxy::https(proxy.0)),
        ];
        let environment = environment.into_iter().flatten().flatten();
        std::iter::once(own)
            .chain(environment.map(|proxy| proxy.no_proxy(NoProxy::from_env())))
            .collect()
    }

    fn own_for(url: &Url) -> Option<Proxy> {
        own().filter(|_| !url.host_str().is_some_and(is_this_computer))
    }

    /// The proxies for HTTP and HTTPS that the environment names.
    fn from_environment() -> [Option<Proxy>; 2] {
        environment(|name| std::env::var(name).ok())
    }

    pub(super) fn environment(get: impl Fn(&str) -> Option<String>) -> [Option<Proxy>; 2] {
        let proxy = |names: [&str; 2]| {
            let address = names.into_iter().find_map(&get)?;
            Proxy::parse(&address).ok().flatten()
        };
        let all = proxy(["ALL_PROXY", "all_proxy"]);
        [
            proxy(["HTTP_PROXY", "http_proxy"]).or_else(|| all.clone()),
            proxy(["HTTPS_PROXY", "https_proxy"]).or(all),
        ]
    }

    /// Whether requests go through a proxy, so that a connection of our own would go past it.
    pub fn in_use() -> bool {
        own().is_some() || from_environment().iter().any(Option::is_some)
    }

    /// Whether `host` is that of a proxy. It may be in the local network where others may not.
    pub fn is_proxy_host(host: &str) -> bool {
        own()
            .into_iter()
            .chain(from_environment().into_iter().flatten())
            .any(|proxy| proxy.host().eq_ignore_ascii_case(host))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn address(typed: &str) -> String {
        Proxy::parse(typed).unwrap().unwrap().0.to_string()
    }

    #[test]
    fn an_address_without_a_kind_is_an_http_proxy() {
        assert_eq!(address("127.0.0.1:7890"), "http://127.0.0.1:7890/");
        assert_eq!(address(" localhost:7890 "), "http://localhost:7890/");
        assert_eq!(address("HTTP://proxy.example"), "http://proxy.example/");
    }

    #[test]
    fn a_socks_proxy_looks_the_names_up() {
        for typed in ["socks5://[::1]", "socks5h://[::1]:1080", "socks://[::1]/"] {
            assert_eq!(
                address(typed).trim_end_matches('/'),
                "socks5h://[::1]:1080",
                "{typed}"
            );
        }
    }

    #[test]
    fn what_is_no_proxy_is_refused() {
        assert_eq!(Proxy::parse("  "), Ok(None));
        assert_eq!(Proxy::parse("ss://proxy.example:1"), Err(Wrong::Kind));
        assert_eq!(Proxy::parse("socks4://proxy.example"), Err(Wrong::Kind));
        for typed in [
            "http://",
            "proxy.example:port",
            "two words",
            "http://proxy.example/proxy.pac",
            "http://proxy.example?a",
        ] {
            assert_eq!(Proxy::parse(typed), Err(Wrong::Address), "{typed}");
        }
    }

    #[test]
    fn the_password_is_not_shown() {
        for (typed, shown) in [
            (
                "http://me:s3cret@proxy.example:80",
                "http://proxy.example:80",
            ),
            ("socks5://me:s3cret@10.0.0.1", "socks5://10.0.0.1:1080"),
        ] {
            let proxy = Proxy::parse(typed).unwrap().unwrap();
            assert_eq!(proxy.to_string(), shown);
            assert_eq!(format!("{proxy:?}"), format!("Proxy({shown})"));
        }
    }

    #[test]
    fn this_computer_is_asked_directly() {
        for host in ["localhost", "LOCALHOST", "127.0.0.1", "127.1.2.3", "[::1]"] {
            assert!(is_this_computer(host), "{host}");
        }
        for host in ["192.168.1.2", "localhost.example", "matrix.org"] {
            assert!(!is_this_computer(host), "{host}");
        }
    }

    #[cfg(not(target_family = "wasm"))]
    #[test]
    fn the_environment_names_proxies_as_for_other_programs() {
        let shown = |set: &[(&str, &str)]| {
            native::environment(|name| {
                let (_, value) = set.iter().find(|(known, _)| *known == name)?;
                Some((*value).to_owned())
            })
            .map(|proxy| proxy.map(|proxy| proxy.to_string()))
        };
        let proxy = |address: &str| Some(address.to_owned());
        assert_eq!(shown(&[]), [None, None]);
        assert_eq!(
            shown(&[("ALL_PROXY", "socks5://a"), ("https_proxy", "b:1")]),
            [proxy("socks5://a:1080"), proxy("http://b:1")]
        );
        // Set to nothing is not set.
        assert_eq!(
            shown(&[("HTTPS_PROXY", ""), ("ALL_PROXY", "a:1")]),
            [proxy("http://a:1"), proxy("http://a:1")]
        );
    }
}
