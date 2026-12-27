#![cfg_attr(target_family = "wasm", allow(dead_code, unused_imports))]
//! OAuth 2.0 login (MSC3861, "next-gen auth") building blocks that do not
//! need a logged-in [`Core`](crate::Core): what to register with the issuer,
//! the loopback listener that receives the browser's redirect, the per-issuer
//! client id store and server discovery.
//!
//! The authorization code flow with PKCE itself is driven by matrix-sdk
//! (`Client::oauth()`); this module supplies the parts around it. We run our
//! own listener instead of the SDK's `local-server` helper because that one
//! takes the *first* request on the port as the answer, so a browser probing
//! `/favicon.ico` or a stray local connection would abort the login.

use diddy_i18n::t;
use std::collections::{BTreeMap, HashMap};
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result};
use matrix_sdk::Client;
use matrix_sdk::authentication::oauth::ClientId;
use matrix_sdk::authentication::oauth::registration::{
    ApplicationType, ClientMetadata, Localized, OAuthGrantType,
};
use matrix_sdk::reqwest::Url;
use matrix_sdk::ruma::api::client::discovery::get_authorization_server_metadata::v1::{
    AuthorizationServerMetadata, Prompt,
};
use matrix_sdk::ruma::api::client::session::get_login_types::v3::{IdentityProvider, LoginType};
use matrix_sdk::ruma::serde::Raw;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
#[cfg(not(target_family = "wasm"))]
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tracing::{debug, warn};

/// How the issuer shows Diddy to the user on its consent page.
pub const CLIENT_NAME: &str = "Diddy";
pub const CLIENT_URI: &str = "https://github.com/DiddyDevs/diddy";

/// How long the browser may take before the login attempt is abandoned.
pub const LOGIN_TIMEOUT: Duration = Duration::from_secs(5 * 60);

/// Bumped whenever [`client_metadata`] changes in a way that makes a client id
/// registered earlier invalid (other redirect URIs, grant types, ...); stored
/// ids from other revisions are ignored and the client registers again.
const REGISTRATION_REVISION: u32 = 1;

/// What a homeserver offers on its login screen.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct LoginOptions {
    /// Browser login through the server's OAuth 2.0 issuer works.
    pub oauth: bool,
    /// The issuer can show its sign-up form (`prompt=create`).
    pub oauth_registration: bool,
    /// Username and password login is enabled. Servers behind the Matrix
    /// Authentication Service often turn it off.
    pub password: bool,
    /// Where the issuer lets the user manage their account.
    pub account_url: Option<String>,
    /// The server lists `m.login.sso`, the browser login that predates OAuth
    /// 2.0. Servers with OAuth take people through the OAuth flow instead, so
    /// this only matters where [`LoginOptions::oauth`] is not set.
    pub sso: bool,
    /// The identity providers of `m.login.sso`, in the order the server lists
    /// them. Empty for a server with a single, unnamed sign-in page.
    pub sso_providers: Vec<SsoProvider>,
}

/// One identity provider of the `m.login.sso` flow.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SsoProvider {
    /// Passed back to the server to start the flow with this provider.
    pub id: String,
    /// What the button says: "Continue with {name}".
    pub name: String,
    /// The provider's logo as an `http(s)` URL, for servers that serve media
    /// without signing in.
    pub icon_url: Option<String>,
}

impl SsoProvider {
    fn from_flow(provider: &IdentityProvider, homeserver: &Url) -> Self {
        Self {
            id: provider.id.clone(),
            name: provider.name.clone(),
            icon_url: provider
                .icon
                .as_ref()
                .and_then(|icon| icon_thumbnail_url(homeserver, icon.as_str())),
        }
    }
}

/// Edge length, in pixels, of the provider logos we ask the server for.
const ICON_SIZE: u32 = 48;

/// Where the server serves a 48 px thumbnail of `mxc://server/media` from, or
/// `None` for anything that is not an `mxc://` URI.
///
/// Nobody is signed in yet, so this is the unauthenticated media endpoint:
/// servers that have turned it off simply show the button without a logo.
pub(crate) fn icon_thumbnail_url(homeserver: &Url, mxc: &str) -> Option<String> {
    let (server, media) = mxc.strip_prefix("mxc://")?.split_once('/')?;
    let valid = |part: &str| {
        !part.is_empty()
            && part.chars().all(|c| {
                c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ':' | '[' | ']')
            })
    };
    if !valid(server) || !valid(media) {
        return None;
    }
    let mut url = homeserver.clone();
    url.set_query(None);
    url.set_fragment(None);
    let base = url.as_str().trim_end_matches('/');
    Some(format!(
        "{base}/_matrix/media/v3/thumbnail/{server}/{media}?width={ICON_SIZE}&height={ICON_SIZE}&method=scale"
    ))
}

/// What the `m.login.sso` flow of a server's login flows says: `None` if there
/// is none, else its identity providers.
pub(crate) fn sso_providers(flows: &[LoginType], homeserver: &Url) -> Option<Vec<SsoProvider>> {
    flows.iter().find_map(|flow| match flow {
        LoginType::Sso(sso) => Some(
            sso.identity_providers
                .iter()
                .map(|provider| SsoProvider::from_flow(provider, homeserver))
                .collect(),
        ),
        _ => None,
    })
}

impl LoginOptions {
    /// What to assume when the server cannot be asked: the classic form.
    pub fn password_only() -> Self {
        Self {
            password: true,
            ..Self::default()
        }
    }

    /// New accounts are made on the server's own pages, so a sign-up form of
    /// ours would only be turned down.
    pub fn registers_in_browser(&self) -> bool {
        self.oauth && (self.oauth_registration || !self.password)
    }

    /// Combines what the server's OAuth metadata, the registered client ids
    /// and its login flows say. `None` metadata means OAuth is unsupported;
    /// `password` is `None` when the login flows could not be read.
    pub(crate) fn from_discovery(
        metadata: Option<&AuthorizationServerMetadata>,
        have_client_id: impl Fn(&str) -> bool,
        password: Option<bool>,
    ) -> Self {
        // Without dynamic registration the client needs an id it already has.
        let oauth = metadata.is_some_and(|metadata| {
            metadata.registration_endpoint.is_some() || have_client_id(metadata.issuer.as_str())
        });
        Self {
            oauth,
            oauth_registration: oauth
                && metadata.is_some_and(|metadata| {
                    metadata.prompt_values_supported.contains(&Prompt::Create)
                }),
            // If we cannot tell, never lock people out of the password form
            // unless the browser login is there to take over.
            password: password.unwrap_or(!oauth),
            account_url: metadata
                .and_then(|metadata| metadata.account_management_uri.as_ref())
                .and_then(web_url),
            ..Self::default()
        }
    }
}

/// Only plain http(s) links may be handed to the system browser.
pub(crate) fn web_url(url: &Url) -> Option<String> {
    (matches!(url.scheme(), "http" | "https") && url.host().is_some()).then(|| url.to_string())
}

/// Asks the homeserver what it offers. Never fails: a server that cannot be
/// reached or does not know OAuth just gets the password form.
pub(crate) async fn discover(client: &Client, ids: &ClientIds) -> LoginOptions {
    let (oauth, matrix_auth) = (client.oauth(), client.matrix_auth());
    // Neither needs the answer of the other.
    let (metadata, flows) = tokio::join!(oauth.server_metadata(), matrix_auth.get_login_types());
    let metadata = match metadata {
        Ok(metadata) => Some(metadata),
        Err(err) => {
            debug!("no OAuth 2.0 support on this homeserver: {err}");
            None
        }
    };
    let flows = match flows {
        Ok(types) => Some(types.flows),
        Err(err) => {
            debug!("reading the login flows failed: {err}");
            None
        }
    };
    let password = flows.as_ref().map(|flows| {
        flows
            .iter()
            .any(|flow| matches!(flow, LoginType::Password(_)))
    });
    let mut options = LoginOptions::from_discovery(
        metadata.as_ref(),
        |issuer| ids.get(issuer).is_some(),
        password,
    );
    if let Some(providers) = flows
        .as_deref()
        .and_then(|flows| sso_providers(flows, &client.homeserver()))
    {
        options.sso = true;
        options.sso_providers = providers;
    }
    options
}

/// The client metadata Diddy registers with an issuer.
///
/// Native clients may use any port on the loopback interface; issuers match
/// the registered `http://127.0.0.1/` against the port-specific redirect URI,
/// so both address families are listed without a port (RFC 8252, section 7.3).
pub fn client_metadata() -> Result<Raw<ClientMetadata>> {
    #[cfg(target_family = "wasm")]
    let (application, redirect_uris) = (ApplicationType::Web, vec![browser::uri()?]);
    #[cfg(not(target_family = "wasm"))]
    let (application, redirect_uris) = {
        let loopback_v4 = Url::parse(&format!("http://{}/", Ipv4Addr::LOCALHOST))?;
        let loopback_v6 = Url::parse(&format!("http://[{}]/", Ipv6Addr::LOCALHOST))?;
        (ApplicationType::Native, vec![loopback_v4, loopback_v6])
    };
    #[cfg(target_family = "wasm")]
    let client_uri = Localized::new(browser::uri()?.join("/")?, None);
    #[cfg(not(target_family = "wasm"))]
    let client_uri = Localized::new(Url::parse(CLIENT_URI)?, None);
    let metadata = ClientMetadata {
        client_name: Some(Localized::new(CLIENT_NAME.to_owned(), [])),
        policy_uri: Some(client_uri.clone()),
        tos_uri: Some(client_uri.clone()),
        ..ClientMetadata::new(
            application,
            vec![OAuthGrantType::AuthorizationCode { redirect_uris }],
            client_uri,
        )
    };
    Raw::new(&metadata).context("failed to encode the OAuth client metadata")
}

// ---- client ids -------------------------------------------------------------

/// Client ids the issuers handed out, so a second login at the same issuer
/// does not register Diddy again (and clutter the issuer's client list).
///
/// A client id is public information, not a credential, so this is a plain
/// JSON file next to the session file.
#[derive(Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ClientIds {
    /// Issuer URL to registration.
    #[serde(default)]
    clients: BTreeMap<String, RegisteredClient>,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
struct RegisteredClient {
    client_id: String,
    #[serde(default)]
    revision: u32,
}

impl ClientIds {
    /// A missing or unreadable file is an empty store: the cost is one more
    /// registration, never a failed login.
    pub fn load(path: &Path) -> Self {
        #[cfg(target_family = "wasm")]
        use crate::browser_storage::read;
        #[cfg(not(target_family = "wasm"))]
        use std::fs::read;
        match read(path) {
            Ok(data) => serde_json::from_slice(&data).unwrap_or_else(|err| {
                warn!(
                    "ignoring the unreadable OAuth client ids in {}: {err}",
                    path.display()
                );
                Self::default()
            }),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Self::default(),
            Err(err) => {
                warn!("failed to read {}: {err}", path.display());
                Self::default()
            }
        }
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        #[cfg(target_family = "wasm")]
        crate::browser_storage::write(path, serde_json::to_string(self)?)?;
        #[cfg(not(target_family = "wasm"))]
        crate::private_file::write(path, serde_json::to_vec_pretty(self)?)?;
        Ok(())
    }

    /// The client id registered at `issuer` by this revision of Diddy.
    pub fn get(&self, issuer: &str) -> Option<&str> {
        self.clients
            .get(issuer)
            .filter(|client| client.revision == REGISTRATION_REVISION)
            .map(|client| client.client_id.as_str())
    }

    /// Every id [`Self::get`] knows by its issuer, or only the one of `issuer`.
    pub fn registrations(&self, issuer: Option<&Url>) -> HashMap<Url, ClientId> {
        self.clients
            .keys()
            .filter_map(|known| {
                let id = ClientId::new(self.get(known)?.to_owned());
                Some((Url::parse(known).ok()?, id))
            })
            .filter(|(known, _)| issuer.is_none_or(|issuer| known == issuer))
            .collect()
    }

    /// Remembers `client_id`; returns whether that changed anything.
    pub fn set(&mut self, issuer: &str, client_id: &str) -> bool {
        if self.get(issuer) == Some(client_id) {
            return false;
        }
        self.clients.insert(
            issuer.to_owned(),
            RegisteredClient {
                client_id: client_id.to_owned(),
                revision: REGISTRATION_REVISION,
            },
        );
        true
    }

    /// Forgets the registration, e.g. because the issuer no longer knows it.
    pub fn forget(&mut self, issuer: &str) -> bool {
        self.clients.remove(issuer).is_some()
    }
}

// ---- the redirect ------------------------------------------------------------

/// What the browser sent to the loopback address.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Redirect {
    /// The authorization succeeded; the query string (`code` and `state`)
    /// goes to the SDK, which exchanges the code.
    Authorized { query: String },
    /// The issuer or the user refused.
    Denied {
        error: String,
        description: Option<String>,
    },
}

/// Reads the request line (`GET /?code=… HTTP/1.1`) of a raw HTTP request.
/// Only `GET` is accepted; a redirect is never anything else.
fn request_target(head: &str) -> Option<&str> {
    let line = head.lines().next()?;
    let mut parts = line.split(' ');
    let (method, target, version) = (parts.next()?, parts.next()?, parts.next()?);
    (method == "GET" && version.starts_with("HTTP/") && parts.next().is_none()).then_some(target)
}

/// The request target as a URL, if it is the root of our own listener. A
/// target is normally a bare path, but `//host/…` (scheme-relative) or an
/// absolute URL would resolve to another host, which is never our redirect.
fn loopback_root(target: &str) -> Option<Url> {
    const BASE: &str = "http://loopback";
    let url = Url::parse(BASE).ok()?.join(target).ok()?;
    (url.scheme() == "http"
        && url.host_str() == Some("loopback")
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && url.path() == "/")
        .then_some(url)
}

/// Decides whether a request target is the answer to *our* authorization
/// request. Anything else (other paths, wrong or missing `state`, no `code`)
/// is `None` and gets ignored, so neither a stray local request nor a forged
/// redirect from a web page can complete or abort the login.
pub(crate) fn parse_redirect(target: &str, expected_state: &str) -> Option<Redirect> {
    let url = loopback_root(target)?;
    let query = url.query()?;
    let mut state_matches = false;
    let mut code = false;
    let mut error = None;
    let mut description = None;
    for (key, value) in url.query_pairs() {
        match key.as_ref() {
            "state" => state_matches = value == expected_state,
            "code" => code = !value.is_empty(),
            "error" => error = Some(value.into_owned()),
            "error_description" => description = Some(value.into_owned()),
            _ => {}
        }
    }
    if !state_matches {
        return None;
    }
    match (error, code) {
        (Some(error), _) => Some(Redirect::Denied { error, description }),
        (None, true) => Some(Redirect::Authorized {
            query: query.to_owned(),
        }),
        (None, false) => None,
    }
}

/// Like [`parse_redirect`], for the `m.login.sso` flow: the server sends the
/// browser back with `loginToken` and the `state` we put into the redirect URL
/// ourselves (it keeps the query it was given). The returned `query` is what
/// the SDK takes to sign in.
pub(crate) fn parse_sso_redirect(target: &str, expected_state: &str) -> Option<Redirect> {
    let url = loopback_root(target)?;
    let query = url.query()?;
    let mut state_matches = false;
    let mut token = false;
    for (key, value) in url.query_pairs() {
        match key.as_ref() {
            "state" => state_matches = value == expected_state,
            "loginToken" => token = !value.is_empty(),
            _ => {}
        }
    }
    (state_matches && token).then(|| Redirect::Authorized {
        query: query.to_owned(),
    })
}

/// Decides whether a request target is the browser's answer, see
/// [`parse_redirect`] and [`parse_sso_redirect`].
type RedirectParser = fn(&str, &str) -> Option<Redirect>;

/// A listener on a free port of the IPv4 loopback interface.
#[cfg(not(target_family = "wasm"))]
pub(crate) struct LoopbackListener {
    listener: TcpListener,
    redirect_uri: Url,
}

/// Largest request head we read; a redirect is a few hundred bytes.
const MAX_REQUEST_HEAD: usize = 8 * 1024;
/// A browser may open a connection speculatively and never use it.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);

#[cfg(not(target_family = "wasm"))]
impl LoopbackListener {
    pub async fn bind() -> Result<Self> {
        let listener = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))
            .await
            .context("could not listen for the browser on 127.0.0.1")?;
        let port = listener.local_addr()?.port();
        let redirect_uri = Url::parse(&format!("http://{}:{port}/", Ipv4Addr::LOCALHOST))?;
        Ok(Self {
            listener,
            redirect_uri,
        })
    }

    pub fn redirect_uri(&self) -> Url {
        self.redirect_uri.clone()
    }

    /// Serves until the browser delivers the answer to the request carrying
    /// `state`. Dropping the future closes the port.
    pub async fn wait(self, state: &str) -> Result<Redirect> {
        self.wait_with(state, parse_redirect).await
    }

    /// [`LoopbackListener::wait`] for another kind of answer.
    pub async fn wait_with(self, state: &str, parse: RedirectParser) -> Result<Redirect> {
        let (found, mut redirects) = mpsc::unbounded_channel();
        loop {
            tokio::select! {
                accepted = self.listener.accept() => {
                    let (stream, _) = accepted.context("the loopback listener failed")?;
                    let state = state.to_owned();
                    let found = found.clone();
                    // One task per connection: an idle speculative connection
                    // must not hold up the real redirect.
                    crate::tasks::spawn(async move {
                        let handled = crate::tasks::time::timeout(
                            REQUEST_TIMEOUT,
                            handle_connection(stream, &state, parse),
                        )
                        .await;
                        if let Ok(Some(redirect)) = handled {
                            let _ = found.send(redirect);
                        }
                    });
                }
                Some(redirect) = redirects.recv() => return Ok(redirect),
            }
        }
    }
}

/// Answers one connection; returns the redirect if it was the real one.
#[cfg(not(target_family = "wasm"))]
async fn handle_connection(
    mut stream: TcpStream,
    state: &str,
    parse: RedirectParser,
) -> Option<Redirect> {
    let mut buffer = Vec::with_capacity(1024);
    let mut chunk = [0u8; 1024];
    while !buffer.windows(4).any(|window| window == b"\r\n\r\n") {
        if buffer.len() >= MAX_REQUEST_HEAD {
            respond(&mut stream, "431 Request Header Fields Too Large", "").await;
            return None;
        }
        match stream.read(&mut chunk).await {
            Ok(0) | Err(_) => return None,
            Ok(read) => buffer.extend_from_slice(&chunk[..read]),
        }
    }
    let head = String::from_utf8_lossy(&buffer);
    let redirect = request_target(&head).and_then(|target| parse(target, state));
    match &redirect {
        Some(Redirect::Authorized { .. }) => {
            respond(
                &mut stream,
                "200 OK",
                &page(
                    t!("You are signed in"),
                    t!("You can close this tab and return to Diddy."),
                ),
            )
            .await;
        }
        Some(Redirect::Denied { .. }) => {
            respond(
                &mut stream,
                "200 OK",
                &page(t!("Sign-in cancelled"), t!("Return to Diddy to try again.")),
            )
            .await;
        }
        None => respond(&mut stream, "404 Not Found", "").await,
    }
    redirect
}

#[cfg(not(target_family = "wasm"))]
async fn respond(stream: &mut TcpStream, status: &str, body: &str) {
    let response = format!(
        "HTTP/1.1 {status}\r\n\
         Content-Type: text/html; charset=utf-8\r\n\
         Content-Length: {}\r\n\
         Cache-Control: no-store\r\n\
         Referrer-Policy: no-referrer\r\n\
         Content-Security-Policy: default-src 'none'; style-src 'unsafe-inline'\r\n\
         Connection: close\r\n\r\n{body}",
        body.len()
    );
    // The browser may already have left; nothing to do about it.
    let _ = stream.write_all(response.as_bytes()).await;
    let _ = stream.shutdown().await;
}

fn page(title: &str, message: &str) -> String {
    format!(
        "<!doctype html><meta charset=utf-8><title>{title}</title>\
         <style>body{{font:16px system-ui,sans-serif;display:grid;place-items:center;\
         height:100vh;margin:0;background:#16161a;color:#f2f2f2}}div{{text-align:center}}\
         p{{opacity:.7}}</style><div><h1>{title}</h1><p>{message}</p></div>"
    )
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const STATE: &str = "s3cr3t-state";

    fn flows(json: serde_json::Value) -> Vec<LoginType> {
        serde_json::from_value(json["flows"].clone()).unwrap()
    }

    fn homeserver() -> Url {
        Url::parse("https://matrix.example.org/").unwrap()
    }

    #[test]
    fn thumbnails_come_from_the_unauthenticated_media_endpoint() {
        assert_eq!(
            icon_thumbnail_url(&homeserver(), "mxc://example.org/AbC123").as_deref(),
            Some(
                "https://matrix.example.org/_matrix/media/v3/thumbnail/example.org/AbC123\
                 ?width=48&height=48&method=scale"
            )
        );
        // A homeserver below a path keeps it.
        let nested = Url::parse("https://example.org/matrix/").unwrap();
        assert!(
            icon_thumbnail_url(&nested, "mxc://example.org/x")
                .unwrap()
                .starts_with("https://example.org/matrix/_matrix/media/v3/thumbnail/")
        );
    }

    #[test]
    fn thumbnails_need_a_plain_mxc_uri() {
        for bad in [
            "https://example.org/x",
            "mxc://example.org",
            "mxc://example.org/",
            "mxc:///media",
            "mxc://example.org/a/b",
            "mxc://example.org/a?b=1",
            "mxc://exam ple.org/a",
        ] {
            assert_eq!(icon_thumbnail_url(&homeserver(), bad), None, "{bad}");
        }
    }

    #[test]
    fn sso_providers_keep_the_servers_order() {
        let found = sso_providers(
            &flows(json!({"flows": [
                {"type": "m.login.password"},
                {"type": "m.login.sso", "identity_providers": [
                    {"id": "oidc-github", "name": "GitHub", "icon": "mxc://example.org/gh"},
                    {"id": "oidc-google", "name": "Google"}
                ]}
            ]})),
            &homeserver(),
        )
        .unwrap();
        assert_eq!(
            found.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(),
            ["oidc-github", "oidc-google"]
        );
        assert_eq!(found[0].name, "GitHub");
        assert!(
            found[0]
                .icon_url
                .as_deref()
                .is_some_and(|url| url.contains("/example.org/gh"))
        );
        assert_eq!(found[1].icon_url, None);
    }

    #[test]
    fn sso_without_providers_is_one_unnamed_page() {
        assert_eq!(
            sso_providers(
                &flows(json!({"flows": [{"type": "m.login.sso"}]})),
                &homeserver()
            ),
            Some(Vec::new())
        );
    }

    #[test]
    fn no_sso_flow_means_no_sso() {
        assert_eq!(
            sso_providers(
                &flows(json!({"flows": [{"type": "m.login.password"}]})),
                &homeserver()
            ),
            None
        );
    }

    #[test]
    fn accepts_the_sso_redirect_with_our_state() {
        assert_eq!(
            parse_sso_redirect("/?state=s3cr3t-state&loginToken=abc", STATE),
            Some(Redirect::Authorized {
                query: "state=s3cr3t-state&loginToken=abc".into()
            })
        );
    }

    #[test]
    fn rejects_sso_requests_that_are_not_our_redirect() {
        // Another attempt, no state, no token, another path.
        assert_eq!(
            parse_sso_redirect("/?state=other&loginToken=abc", STATE),
            None
        );
        assert_eq!(parse_sso_redirect("/?loginToken=abc", STATE), None);
        assert_eq!(parse_sso_redirect("/?state=s3cr3t-state", STATE), None);
        assert_eq!(
            parse_sso_redirect("/?state=s3cr3t-state&loginToken=", STATE),
            None
        );
        assert_eq!(parse_sso_redirect("/favicon.ico", STATE), None);
        assert_eq!(
            parse_sso_redirect("/x?state=s3cr3t-state&loginToken=a", STATE),
            None
        );
        // An OAuth answer is not an SSO answer.
        assert_eq!(
            parse_sso_redirect("/?code=abc&state=s3cr3t-state", STATE),
            None
        );
    }

    #[test]
    fn client_metadata_describes_a_native_loopback_client() {
        let raw = client_metadata().unwrap();
        let value: serde_json::Value = serde_json::from_str(raw.json().get()).unwrap();
        assert_eq!(value["client_name"], "Diddy");
        assert_eq!(value["client_uri"], CLIENT_URI);
        assert_eq!(value["application_type"], "native");
        assert_eq!(value["token_endpoint_auth_method"], "none");
        assert_eq!(
            value["redirect_uris"],
            json!(["http://127.0.0.1/", "http://[::1]/"])
        );
        assert!(
            value["grant_types"]
                .as_array()
                .unwrap()
                .contains(&json!("authorization_code"))
        );
    }

    #[test]
    fn accepts_the_redirect_with_our_state() {
        assert_eq!(
            parse_redirect("/?code=abc%20def&state=s3cr3t-state", STATE),
            Some(Redirect::Authorized {
                query: "code=abc%20def&state=s3cr3t-state".into()
            })
        );
        // Parameter order does not matter.
        assert!(matches!(
            parse_redirect("/?state=s3cr3t-state&code=abc", STATE),
            Some(Redirect::Authorized { .. })
        ));
    }

    #[test]
    fn rejects_requests_that_are_not_our_redirect() {
        // Wrong or missing state: forged or from an older attempt.
        assert_eq!(parse_redirect("/?code=abc&state=other", STATE), None);
        assert_eq!(parse_redirect("/?code=abc", STATE), None);
        assert_eq!(parse_redirect("/?error=access_denied", STATE), None);
        // Other paths, no query, no code.
        assert_eq!(parse_redirect("/favicon.ico", STATE), None);
        assert_eq!(
            parse_redirect("/other?code=abc&state=s3cr3t-state", STATE),
            None
        );
        assert_eq!(parse_redirect("/", STATE), None);
        assert_eq!(parse_redirect("/?state=s3cr3t-state", STATE), None);
        assert_eq!(parse_redirect("/?code=&state=s3cr3t-state", STATE), None);
        // A state that merely contains ours is not ours.
        assert_eq!(
            parse_redirect("/?code=abc&state=s3cr3t-state-and-more", STATE),
            None
        );
    }

    #[test]
    fn targets_that_name_another_host_are_not_our_redirect() {
        for target in [
            "//evil.example/?code=abc&state=s3cr3t-state",
            "http://evil.example/?code=abc&state=s3cr3t-state",
            "https://loopback/?code=abc&state=s3cr3t-state",
            "http://loopback:81/?code=abc&state=s3cr3t-state",
            "//user@loopback/?code=abc&state=s3cr3t-state",
        ] {
            assert_eq!(parse_redirect(target, STATE), None, "{target}");
            let sso = target.replace("code=", "loginToken=");
            assert_eq!(parse_sso_redirect(&sso, STATE), None, "{sso}");
        }
    }

    #[test]
    fn reports_a_refusal_with_the_right_state() {
        assert_eq!(
            parse_redirect(
                "/?error=access_denied&error_description=No%20thanks&state=s3cr3t-state",
                STATE
            ),
            Some(Redirect::Denied {
                error: "access_denied".into(),
                description: Some("No thanks".into()),
            })
        );
    }

    #[test]
    fn reads_only_get_request_lines() {
        assert_eq!(
            request_target("GET /?code=1&state=2 HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n"),
            Some("/?code=1&state=2")
        );
        assert_eq!(request_target("POST / HTTP/1.1\r\n\r\n"), None);
        assert_eq!(request_target("GET /\r\n\r\n"), None);
        assert_eq!(request_target("GET / FTP/1.1 extra\r\n\r\n"), None);
        assert_eq!(request_target(""), None);
    }

    async fn request(port: u16, target: &str) -> String {
        let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port))
            .await
            .unwrap();
        stream
            .write_all(format!("GET {target} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n").as_bytes())
            .await
            .unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).await.unwrap();
        response
    }

    #[tokio::test]
    async fn listener_ignores_strays_and_returns_the_real_redirect() {
        let listener = LoopbackListener::bind().await.unwrap();
        let uri = listener.redirect_uri();
        assert_eq!(uri.host_str(), Some("127.0.0.1"));
        let port = uri.port().expect("a concrete port");
        let waiting = tokio::spawn(listener.wait(STATE));

        // An idle connection, a favicon probe and a forged redirect first.
        let _idle = TcpStream::connect((Ipv4Addr::LOCALHOST, port))
            .await
            .unwrap();
        assert!(
            request(port, "/favicon.ico")
                .await
                .starts_with("HTTP/1.1 404")
        );
        assert!(
            request(port, "/?code=evil&state=wrong")
                .await
                .starts_with("HTTP/1.1 404")
        );
        assert!(!waiting.is_finished());

        let response = request(port, "/?code=good&state=s3cr3t-state").await;
        assert!(response.starts_with("HTTP/1.1 200"));
        assert!(response.contains("You are signed in"));
        assert_eq!(
            waiting.await.unwrap().unwrap(),
            Redirect::Authorized {
                query: "code=good&state=s3cr3t-state".into()
            }
        );
    }

    #[test]
    fn client_ids_persist_per_issuer_and_survive_a_reload() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("oauth_clients.json");
        assert_eq!(ClientIds::load(&path), ClientIds::default());

        let mut ids = ClientIds::default();
        assert!(ids.set("https://auth.example.org/", "client-a"));
        assert!(!ids.set("https://auth.example.org/", "client-a"));
        assert!(ids.set("https://auth.other.example/", "client-b"));
        ids.save(&path).unwrap();

        let ids = ClientIds::load(&path);
        let url = |url| Url::parse(url).unwrap();
        let (a, b) = (
            url("https://auth.example.org/"),
            url("https://auth.other.example/"),
        );
        let all = ids.registrations(None);
        assert_eq!(all.len(), 2);
        assert_eq!(all[&a].as_str(), "client-a");
        assert_eq!(all[&b].as_str(), "client-b");
        let one = ids.registrations(Some(&b));
        assert_eq!(one.keys().collect::<Vec<_>>(), [&b]);
        let unknown = url("https://unknown.example/");
        assert!(ids.registrations(Some(&unknown)).is_empty());

        assert_eq!(ids.get("https://auth.example.org/"), Some("client-a"));
        assert_eq!(ids.get("https://auth.other.example/"), Some("client-b"));
        assert_eq!(ids.get("https://unknown.example/"), None);

        let mut ids = ids;
        assert!(ids.forget("https://auth.example.org/"));
        assert!(!ids.forget("https://auth.example.org/"));
        assert_eq!(ids.get("https://auth.example.org/"), None);
    }

    #[test]
    fn client_ids_from_another_revision_or_a_broken_file_are_ignored() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("oauth_clients.json");

        std::fs::write(
            &path,
            json!({"clients": {"https://auth.example.org/": {"client_id": "old", "revision": 0}}})
                .to_string(),
        )
        .unwrap();
        assert_eq!(
            ClientIds::load(&path).get("https://auth.example.org/"),
            None
        );
        assert!(ClientIds::load(&path).registrations(None).is_empty());

        std::fs::write(&path, "{ not json").unwrap();
        assert_eq!(ClientIds::load(&path), ClientIds::default());
    }

    fn metadata(extra: serde_json::Value) -> AuthorizationServerMetadata {
        let mut value = json!({
            "issuer": "https://auth.example.org/",
            "authorization_endpoint": "https://auth.example.org/authorize",
            "token_endpoint": "https://auth.example.org/token",
            "revocation_endpoint": "https://auth.example.org/revoke",
            "response_types_supported": ["code"],
            "grant_types_supported": ["authorization_code", "refresh_token"],
            "response_modes_supported": ["query", "fragment"],
            "code_challenge_methods_supported": ["S256"],
        });
        value
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        Raw::<AuthorizationServerMetadata>::from_json_string(value.to_string())
            .unwrap()
            .deserialize()
            .unwrap()
    }

    #[test]
    fn discovery_offers_what_the_server_supports() {
        let full = metadata(json!({
            "registration_endpoint": "https://auth.example.org/register",
            "prompt_values_supported": ["create"],
            "account_management_uri": "https://auth.example.org/account",
        }));
        // MAS-only server: browser login, sign-up and no password.
        assert_eq!(
            LoginOptions::from_discovery(Some(&full), |_| false, Some(false)),
            LoginOptions {
                oauth: true,
                oauth_registration: true,
                password: false,
                account_url: Some("https://auth.example.org/account".into()),
                ..LoginOptions::default()
            }
        );
        // Both enabled.
        let both = LoginOptions::from_discovery(Some(&full), |_| false, Some(true));
        assert!(both.oauth && both.password);

        // No sign-up prompt advertised.
        let plain = metadata(json!({"registration_endpoint": "https://auth.example.org/register"}));
        let options = LoginOptions::from_discovery(Some(&plain), |_| false, Some(false));
        assert!(options.oauth && !options.oauth_registration);
    }

    #[test]
    fn registration_goes_to_the_browser_when_the_issuer_owns_the_accounts() {
        let options = |oauth, oauth_registration, password| LoginOptions {
            oauth,
            oauth_registration,
            password,
            ..LoginOptions::default()
        };
        // The issuer has a sign-up form, with or without password login.
        assert!(options(true, true, false).registers_in_browser());
        assert!(options(true, true, true).registers_in_browser());
        // OAuth only, no sign-up prompt: still nothing for our form to do.
        assert!(options(true, false, false).registers_in_browser());
        // Passwords work and the issuer offers no sign-up: keep the form.
        assert!(!options(true, false, true).registers_in_browser());
        assert!(!LoginOptions::password_only().registers_in_browser());
    }

    #[test]
    fn discovery_needs_a_way_to_get_a_client_id() {
        let no_registration = metadata(json!({}));
        assert!(!LoginOptions::from_discovery(Some(&no_registration), |_| false, None).oauth);
        // A client id we already hold is enough.
        assert!(
            LoginOptions::from_discovery(
                Some(&no_registration),
                |issuer| issuer == "https://auth.example.org/",
                None
            )
            .oauth
        );
    }

    #[test]
    fn discovery_never_hides_the_only_way_to_sign_in() {
        // Not an OAuth server, login flows unreadable: show the password form.
        assert_eq!(
            LoginOptions::from_discovery(None, |_| false, None),
            LoginOptions::password_only()
        );
        // OAuth server whose login flows are unreadable: the browser takes over.
        let full = metadata(json!({"registration_endpoint": "https://auth.example.org/register"}));
        assert!(!LoginOptions::from_discovery(Some(&full), |_| false, None).password);
    }

    #[test]
    fn account_url_must_be_a_web_url() {
        let metadata = metadata(json!({
            "registration_endpoint": "https://auth.example.org/register",
            "account_management_uri": "file:///etc/passwd",
        }));
        let options = LoginOptions::from_discovery(Some(&metadata), |_| false, Some(true));
        assert_eq!(options.account_url, None);
    }
}

#[cfg(target_family = "wasm")]
pub(crate) use browser::LoopbackListener;

#[cfg(target_family = "wasm")]
mod browser {
    use super::*;
    use web_sys::wasm_bindgen::prelude::*;
    #[wasm_bindgen]
    extern "C" {
        #[wasm_bindgen(js_name=diddyRedirectUri)]
        fn redirect_uri() -> String;
        #[wasm_bindgen(catch,js_name=diddyListen)]
        fn listen(state: &str, send: &Closure<dyn Fn(String)>) -> Result<JsValue, JsValue>;
        #[wasm_bindgen(js_name=diddyCloseListener)]
        fn close(channel: &JsValue);
    }
    pub(super) fn uri() -> Result<Url> {
        Ok(Url::parse(&redirect_uri())?)
    }

    // Dropping a cancelled or timed-out wait must release the JS callback.
    struct Listener(JsValue);
    impl Drop for Listener {
        fn drop(&mut self) {
            close(&self.0)
        }
    }

    pub(crate) struct LoopbackListener(Url);
    impl LoopbackListener {
        pub async fn bind() -> Result<Self> {
            Ok(Self(uri()?))
        }
        pub fn redirect_uri(&self) -> Url {
            self.0.clone()
        }
        pub async fn wait(self, state: &str) -> Result<Redirect> {
            self.wait_with(state, parse_redirect).await
        }
        pub async fn wait_with(self, state: &str, parse: RedirectParser) -> Result<Redirect> {
            let (tx, rx) = async_channel::bounded(1);
            let expected = state.to_owned();
            let receive = Closure::new(move |target: String| {
                if let Some(redirect) = parse(&target, &expected) {
                    let _ = tx.try_send(redirect);
                }
            });
            let _listener = Listener(
                listen(state, &receive)
                    .map_err(|_| anyhow::anyhow!("Cannot receive the sign-in response"))?,
            );
            Ok(rx.recv().await?)
        }
    }
}
