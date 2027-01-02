#![cfg_attr(target_family = "wasm", allow(dead_code, unused_imports))]
//! The page of a plugin (permission `page`), served by Diddy itself on 127.0.0.1.
//!
//! GPUI cannot show web pages, and embedded players need a real http origin, so the page the
//! plugin gave with `set-page` comes from a small local server: `http://127.0.0.1:<port>/<token>/`.
//! The random token in the path keeps other local processes and web sites from driving it; every
//! other request is answered with 404. The page runs in a webview embedded in the call window
//! or in the default browser. What it may load is fixed by a content security policy built from
//! the manifest's `frame-hosts` ([`page_csp`]), so it reaches no site the plugin did not name.
//! Every answer also forbids camera, microphone, position and screen capture.
//!
//! The page talks to the plugin through `diddy.js` (`page.js`), which speaks this protocol
//! (JSON), all paths below `/<token>/`:
//!
//! * `GET ` the page; a placeholder that reloads itself while there is none.
//! * `GET diddy.js` the script.
//! * `GET poll` the first request of a page (no `after`) answers at once with
//!   `{"next":N,"items":[]}` and reports [`PageReport::Connected`]. Then the page asks
//!   `GET poll?after=N`, which waits up to 25 s for items newer than `N` and answers
//!   `{"next":M,"items":[{"message":"<text of the plugin>"} | {"reload":true}]}`.
//! * `POST report` with `{"messages":["<text of the page>"]}` answers 204; each text becomes a
//!   [`PageReport::Message`], unread: the plugin reads it.

use std::collections::VecDeque;
use std::io;
use std::net::{Ipv4Addr, SocketAddr, TcpListener as StdTcpListener};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use bytes::Bytes;
#[cfg(not(target_family = "wasm"))]
use http_body_util::{BodyExt as _, Full, Limited};
#[cfg(not(target_family = "wasm"))]
use hyper::body::Incoming;
#[cfg(not(target_family = "wasm"))]
use hyper::header::{self, HeaderValue};
#[cfg(not(target_family = "wasm"))]
use hyper::server::conn::http1;
#[cfg(not(target_family = "wasm"))]
use hyper::service::service_fn;
#[cfg(not(target_family = "wasm"))]
use hyper::{Method, Request, Response, StatusCode};
#[cfg(not(target_family = "wasm"))]
use hyper_util::rt::{TokioIo, TokioTimer};
use rand::RngExt as _;
use serde::Deserialize;
use serde_json::{Value, json};
#[cfg(not(target_family = "wasm"))]
use tokio::net::TcpListener;
use tokio::runtime::Handle;
use tokio::sync::watch;
#[cfg(not(target_family = "wasm"))]
use tokio::task::{JoinHandle, JoinSet};

const SCRIPT: &str = include_str!("page.js");
/// What the page shows until the plugin gave its own: nothing, and a reload every second.
const PLACEHOLDER: &str = "<!doctype html><html><head><meta charset=\"utf-8\">\
    <meta http-equiv=\"refresh\" content=\"1\"><style>html{background:#0d0d0f}</style></head>\
    <body></body></html>";
const PLACEHOLDER_CSP: &str = "default-src 'none'; style-src 'unsafe-inline'";
/// Neither the page nor a frame in it gets these. The webview refuses them too, but where the
/// page runs in the browser only this does. What a video player needs (autoplay, fullscreen,
/// encrypted media) is not listed and so stays as it is.
const PERMISSIONS_POLICY: &str = "camera=(), microphone=(), geolocation=(), display-capture=()";
const POLL_WAIT: Duration = Duration::from_secs(25);
const MAX_QUEUE: usize = 512;
const MAX_REPORT_BYTES: usize = 512 * 1024;
/// A text of the page longer than this is dropped (the plugin host's limit for the other way).
const MAX_MESSAGE_BYTES: usize = 64 * 1024;
const REPORT_BUFFER: usize = 1024;

/// What the page tells us.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PageReport {
    /// A page started (opened or reloaded): it knows nothing yet.
    Connected,
    /// A text the page sent.
    Message(String),
}

/// The document of the plugin and the sites it may embed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PageDocument {
    pub html: Arc<str>,
    /// Host names (validated by the plugin host's manifest check: letters, digits, `-`, `.`).
    pub frame_hosts: Vec<String>,
}

/// The content security policy of a plugin's page: its own inline code and `diddy.js`, `data:`
/// images, frames of `frame_hosts` over HTTPS and nothing else. A host that is not a plain
/// name is left out, so nothing can be smuggled into the policy.
pub fn page_csp(frame_hosts: &[String]) -> String {
    let frames: Vec<String> = frame_hosts
        .iter()
        .filter(|host| {
            !host.is_empty()
                && host
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '.')
        })
        .map(|host| format!("https://{host}"))
        .collect();
    let frame_src = if frames.is_empty() {
        "'none'".to_owned()
    } else {
        frames.join(" ")
    };
    format!(
        "default-src 'none'; script-src 'self' 'unsafe-inline'; style-src 'unsafe-inline'; \
         img-src data:; connect-src 'self'; frame-src {frame_src}; base-uri 'none'; \
         form-action 'none'"
    )
}

#[derive(Deserialize)]
struct ReportBody {
    messages: Vec<Value>,
}

/// The texts of a report; anything else, and texts that are too long, are dropped.
fn reports_of(body: &[u8]) -> Vec<PageReport> {
    let Ok(body) = serde_json::from_slice::<ReportBody>(body) else {
        return Vec::new();
    };
    body.messages
        .into_iter()
        .filter_map(|message| match message {
            Value::String(text) if text.len() <= MAX_MESSAGE_BYTES => {
                Some(PageReport::Message(text))
            }
            _ => None,
        })
        .collect()
}

/// Compares without stopping at the first difference.
fn same_token(given: &str, token: &str) -> bool {
    given.len() == token.len()
        && given
            .bytes()
            .zip(token.bytes())
            .fold(0, |diff, (a, b)| diff | (a ^ b))
            == 0
}

/// What a request is for, below the token.
#[derive(Debug, PartialEq, Eq)]
enum Route {
    Page,
    Script,
    Poll { after: Option<u64> },
    Report,
}

/// `None` for everything that is not ours: a wrong token, an unknown path or method.
#[cfg(not(target_family = "wasm"))]
fn route(method: &Method, path: &str, query: Option<&str>, token: &str) -> Option<Route> {
    let (given, rest) = path.strip_prefix('/')?.split_once('/')?;
    if !same_token(given, token) {
        return None;
    }
    match (method, rest) {
        (&Method::GET, "") => Some(Route::Page),
        (&Method::GET, "diddy.js") => Some(Route::Script),
        (&Method::GET, "poll") => {
            let after = query
                .into_iter()
                .flat_map(|q| q.split('&'))
                .find_map(|pair| pair.strip_prefix("after="))
                .and_then(|value| value.parse().ok());
            Some(Route::Poll { after })
        }
        (&Method::POST, "report") => Some(Route::Report),
        _ => None,
    }
}

#[derive(Default)]
struct Queue {
    /// Number of the last item.
    last: u64,
    items: VecDeque<(u64, Value)>,
}

struct ServerState {
    token: String,
    host: String,
    document: Mutex<Option<PageDocument>>,
    queue: Mutex<Queue>,
    last: watch::Sender<u64>,
    reports: async_channel::Sender<PageReport>,
}

#[cfg(not(target_family = "wasm"))]
impl ServerState {
    fn push(&self, item: Value) {
        let mut queue = self.queue.lock().unwrap_or_else(PoisonError::into_inner);
        queue.last += 1;
        let number = queue.last;
        queue.items.push_back((number, item));
        if queue.items.len() > MAX_QUEUE {
            queue.items.pop_front();
        }
        self.last.send_replace(queue.last);
    }

    /// The items after `after` and the number to ask from next time.
    fn since(&self, after: u64) -> (u64, Vec<Value>) {
        let queue = self.queue.lock().unwrap_or_else(PoisonError::into_inner);
        let items = queue
            .items
            .iter()
            .filter(|(number, _)| *number > after)
            .map(|(_, item)| item.clone())
            .collect();
        (queue.last.max(after), items)
    }

    async fn poll(&self, after: Option<u64>) -> Value {
        let after = match after {
            Some(after) => after,
            None => {
                let _ = self.reports.try_send(PageReport::Connected);
                // A page that starts over does not want what happened before.
                let last = self
                    .queue
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .last;
                return json!({"next": last, "items": []});
            }
        };
        let mut changes = self.last.subscribe();
        let _ = tokio::time::timeout(POLL_WAIT, changes.wait_for(|last| *last > after)).await;
        let (next, items) = self.since(after);
        json!({"next": next, "items": items})
    }

    fn page(&self) -> Response<Full<Bytes>> {
        let document = self
            .document
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let (body, csp) = match document {
            Some(document) => (
                Bytes::from(document.html.as_bytes().to_vec()),
                page_csp(&document.frame_hosts),
            ),
            None => (
                Bytes::from_static(PLACEHOLDER.as_bytes()),
                PLACEHOLDER_CSP.to_owned(),
            ),
        };
        let mut response = Response::new(Full::new(body));
        let headers = response.headers_mut();
        headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("text/html; charset=utf-8"),
        );
        if let Ok(csp) = HeaderValue::from_str(&csp) {
            headers.insert(header::CONTENT_SECURITY_POLICY, csp);
        }
        response
    }

    async fn respond(&self, request: Request<Incoming>) -> Response<Full<Bytes>> {
        let host_ok = request
            .headers()
            .get(header::HOST)
            .and_then(|host| host.to_str().ok())
            .is_some_and(|host| host == self.host);
        let route = host_ok
            .then(|| {
                route(
                    request.method(),
                    request.uri().path(),
                    request.uri().query(),
                    &self.token,
                )
            })
            .flatten();
        let mut response = match route {
            None => status(StatusCode::NOT_FOUND),
            Some(Route::Page) => self.page(),
            Some(Route::Script) => {
                let mut response = Response::new(Full::new(Bytes::from_static(SCRIPT.as_bytes())));
                response.headers_mut().insert(
                    header::CONTENT_TYPE,
                    HeaderValue::from_static("text/javascript; charset=utf-8"),
                );
                response
            }
            Some(Route::Poll { after }) => json_response(&self.poll(after).await),
            Some(Route::Report) => {
                match Limited::new(request.into_body(), MAX_REPORT_BYTES)
                    .collect()
                    .await
                {
                    Ok(body) => {
                        for report in reports_of(&body.to_bytes()) {
                            let _ = self.reports.try_send(report);
                        }
                        status(StatusCode::NO_CONTENT)
                    }
                    Err(_) => status(StatusCode::PAYLOAD_TOO_LARGE),
                }
            }
        };
        let headers = response.headers_mut();
        headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        headers.insert(
            header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        );
        headers.insert(
            "permissions-policy",
            HeaderValue::from_static(PERMISSIONS_POLICY),
        );
        response
    }
}

#[cfg(not(target_family = "wasm"))]
fn status(code: StatusCode) -> Response<Full<Bytes>> {
    let mut response = Response::new(Full::default());
    *response.status_mut() = code;
    response
}

#[cfg(not(target_family = "wasm"))]
fn json_response(value: &Value) -> Response<Full<Bytes>> {
    let mut response = Response::new(Full::new(Bytes::from(value.to_string())));
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    response
}

/// The running server. Dropping it stops it, and the connections with it.
#[cfg(not(target_family = "wasm"))]
pub struct PageServer {
    url: String,
    origin: String,
    state: Arc<ServerState>,
    task: JoinHandle<()>,
}

#[cfg(not(target_family = "wasm"))]
impl PageServer {
    /// Starts listening on a free port of 127.0.0.1 (and nothing else). The receiver gets what
    /// the page reports.
    pub fn start(runtime: &Handle) -> io::Result<(Self, async_channel::Receiver<PageReport>)> {
        let listener = StdTcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        listener.set_nonblocking(true)?;
        let SocketAddr::V4(address) = listener.local_addr()? else {
            return Err(io::Error::other("not an IPv4 address"));
        };
        let listener = {
            let _entered = runtime.enter();
            TcpListener::from_std(listener)?
        };
        let token = hex::encode(rand::rng().random::<[u8; 16]>());
        let origin = format!("http://{address}");
        let (reports, receiver) = async_channel::bounded(REPORT_BUFFER);
        let state = Arc::new(ServerState {
            token: token.clone(),
            host: address.to_string(),
            document: Mutex::new(None),
            queue: Mutex::new(Queue::default()),
            last: watch::channel(0).0,
            reports,
        });
        let task = runtime.spawn(serve(listener, Arc::clone(&state)));
        Ok((
            Self {
                url: format!("{origin}/{token}/"),
                origin,
                state,
                task,
            },
            receiver,
        ))
    }

    /// The address of the page, with the token.
    pub fn url(&self) -> &str {
        &self.url
    }

    /// `http://127.0.0.1:<port>`, the page's origin.
    pub fn origin(&self) -> &str {
        &self.origin
    }

    /// Serves `document` from now on (none: the placeholder). A page that is open reloads
    /// when it changed.
    pub fn set_document(&self, document: Option<PageDocument>) {
        let changed = {
            let mut current = self
                .state
                .document
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let changed = *current != document;
            *current = document;
            changed
        };
        if changed {
            self.state.push(json!({"reload": true}));
        }
    }

    /// Sends a text of the plugin to the page.
    pub fn post(&self, message: String) {
        self.state.push(json!({"message": message}));
    }
}

#[cfg(not(target_family = "wasm"))]
impl Drop for PageServer {
    fn drop(&mut self) {
        // Ends the accept loop; its connections go with its `JoinSet`.
        self.task.abort();
    }
}

#[cfg(not(target_family = "wasm"))]
async fn serve(listener: TcpListener, state: Arc<ServerState>) {
    let mut connections = JoinSet::new();
    loop {
        let stream = match listener.accept().await {
            Ok((stream, _)) => stream,
            Err(error) => {
                tracing::warn!("plugin page: cannot accept a connection: {error}");
                tokio::time::sleep(Duration::from_millis(200)).await;
                continue;
            }
        };
        while connections.try_join_next().is_some() {}
        let state = Arc::clone(&state);
        connections.spawn(async move {
            let service = service_fn(move |request| {
                let state = Arc::clone(&state);
                async move { Ok::<_, std::convert::Infallible>(state.respond(request).await) }
            });
            let connection = http1::Builder::new()
                .timer(TokioTimer::new())
                .header_read_timeout(Duration::from_secs(10))
                .serve_connection(TokioIo::new(stream), service);
            if let Err(error) = connection.await {
                tracing::debug!("plugin page: connection ended: {error}");
            }
        });
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods)]
mod tests {
    use super::*;

    #[test]
    fn the_script_speaks_the_protocol() {
        // The script is not generated, so its side of the protocol is checked here.
        for word in [
            "poll", "after=", "report", "messages", "items", "reload", "listen", "send",
        ] {
            assert!(SCRIPT.contains(word), "{word}");
        }
    }

    #[test]
    fn the_policy_allows_the_named_frames_and_nothing_else() {
        let csp = page_csp(&["www.youtube-nocookie.com".into(), "a-b.example.org".into()]);
        assert!(
            csp.contains("frame-src https://www.youtube-nocookie.com https://a-b.example.org;")
        );
        assert!(csp.starts_with("default-src 'none';"));
        assert!(csp.contains("connect-src 'self';"));
        assert!(!csp.contains('*'));
        assert!(page_csp(&[]).contains("frame-src 'none';"));
        // Whatever is not a plain host name stays out.
        let sneaky = page_csp(&[
            "a.org; script-src *".into(),
            "*".into(),
            "https://x.org".into(),
            "Example.org".into(),
            String::new(),
        ]);
        assert!(sneaky.contains("frame-src 'none';"), "{sneaky}");
    }

    #[test]
    fn only_the_right_token_gets_a_route() {
        let get = |path, query| route(&Method::GET, path, query, "secret");
        assert_eq!(get("/secret/", None), Some(Route::Page));
        assert_eq!(get("/secret/diddy.js", None), Some(Route::Script));
        assert_eq!(get("/secret/poll", None), Some(Route::Poll { after: None }));
        assert_eq!(
            get("/secret/poll", Some("after=7")),
            Some(Route::Poll { after: Some(7) })
        );
        assert_eq!(
            get("/secret/poll", Some("after=x")),
            Some(Route::Poll { after: None })
        );
        assert_eq!(
            route(&Method::POST, "/secret/report", None, "secret"),
            Some(Route::Report)
        );
        for path in [
            "/",
            "/poll",
            "/diddy.js",
            "/secre/",
            "/secret",
            "/secretx/",
            "/other/poll",
            "//poll",
        ] {
            assert_eq!(get(path, None), None, "{path}");
        }
        assert_eq!(get("/secret/other", None), None);
        assert_eq!(route(&Method::POST, "/secret/poll", None, "secret"), None);
        assert_eq!(route(&Method::GET, "/secret/report", None, "secret"), None);
        assert_eq!(route(&Method::PUT, "/secret/", None, "secret"), None);
    }

    #[test]
    fn reports_keep_only_texts_of_the_page() {
        let state = r#"{"event":"onStateChange","info":1}"#;
        let body = json!({"messages":[state, "x".repeat(MAX_MESSAGE_BYTES + 1), 5, {"a":1}]});
        assert_eq!(
            reports_of(body.to_string().as_bytes()),
            [PageReport::Message(state.into())]
        );
        assert!(reports_of(b"not json").is_empty());
        assert!(reports_of(br#"{"messages":"x"}"#).is_empty());
    }

    async fn get(url: &str) -> reqwest::Response {
        reqwest::get(url).await.unwrap()
    }

    async fn poll(url: String) -> Value {
        get(&url).await.json().await.unwrap()
    }

    #[tokio::test]
    async fn every_answer_forbids_camera_microphone_position_and_screen() {
        let (server, _reports) = PageServer::start(&Handle::current()).unwrap();
        let base = server.url().to_owned();
        let policy = |response: reqwest::Response| {
            let value = response.headers().get("permissions-policy");
            value
                .and_then(|v| v.to_str().ok())
                .unwrap_or_default()
                .to_owned()
        };
        let expected = "camera=(), microphone=(), geolocation=(), display-capture=()";
        // The placeholder first, then the plugin's page and everything around it.
        assert_eq!(policy(get(&base).await), expected);
        server.set_document(Some(PageDocument {
            html: "<!doctype html><p>plugin</p>".into(),
            frame_hosts: Vec::new(),
        }));
        for url in [
            base.clone(),
            format!("{base}diddy.js"),
            format!("{base}poll"),
            format!("{}/wrong/", server.origin()),
        ] {
            assert_eq!(policy(get(&url).await), expected, "{url}");
        }
        let report = reqwest::Client::new()
            .post(format!("{base}report"))
            .body(r#"{"messages":[]}"#)
            .send()
            .await
            .unwrap();
        assert_eq!(policy(report), expected);
    }

    #[tokio::test]
    async fn the_server_serves_the_page_and_the_conversation() {
        let (server, reports) = PageServer::start(&Handle::current()).unwrap();
        let base = server.url().to_owned();
        assert!(base.starts_with("http://127.0.0.1:"));
        assert!(server.origin().starts_with("http://127.0.0.1:"));

        // Until the plugin gave its page there is a placeholder that reloads itself.
        let placeholder = get(&base).await;
        assert_eq!(placeholder.status(), 200);
        assert_eq!(
            placeholder.headers()["content-security-policy"],
            PLACEHOLDER_CSP
        );
        assert!(placeholder.text().await.unwrap().contains("refresh"));

        server.set_document(Some(PageDocument {
            html: "<!doctype html><p>plugin</p>".into(),
            frame_hosts: vec!["www.youtube-nocookie.com".into()],
        }));
        let page = get(&base).await;
        assert_eq!(page.status(), 200);
        assert!(
            page.headers()["content-security-policy"]
                .to_str()
                .unwrap()
                .contains("frame-src https://www.youtube-nocookie.com;")
        );
        assert_eq!(page.text().await.unwrap(), "<!doctype html><p>plugin</p>");
        let script = get(&format!("{base}diddy.js")).await;
        assert_eq!(script.status(), 200);
        assert!(
            script.headers()["content-type"]
                .to_str()
                .unwrap()
                .starts_with("text/javascript")
        );

        // no token, a wrong one, a wrong method
        let root = server.origin().to_owned();
        assert_eq!(get(&format!("{root}/")).await.status(), 404);
        assert_eq!(get(&format!("{root}/wrong/")).await.status(), 404);
        assert_eq!(get(&format!("{base}nothing")).await.status(), 404);
        let client = reqwest::Client::new();
        assert_eq!(client.post(&base).send().await.unwrap().status(), 404);

        // the first poll starts over and tells Diddy that a page is there
        let first = poll(format!("{base}poll")).await;
        assert_eq!(first, json!({"next":1,"items":[]}));
        assert_eq!(reports.recv().await.unwrap(), PageReport::Connected);

        // texts reach a waiting poll, in order
        let waiting = tokio::spawn(poll(format!("{base}poll?after=1")));
        tokio::time::sleep(Duration::from_millis(100)).await;
        server.post("one".into());
        server.post(r#"{"two":2}"#.into());
        let answer = tokio::time::timeout(Duration::from_secs(5), waiting)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(answer["next"], 3);
        assert_eq!(
            answer["items"],
            json!([{"message":"one"},{"message":"{\"two\":2}"}])
        );
        // items that are already there come at once, and only the newer ones
        let later = poll(format!("{base}poll?after=2")).await;
        assert_eq!(later, json!({"next":3,"items":[{"message":"{\"two\":2}"}]}));
        // a page that starts over gets none of the old items
        let again = poll(format!("{base}poll")).await;
        assert_eq!(again, json!({"next":3,"items":[]}));
        assert_eq!(reports.recv().await.unwrap(), PageReport::Connected);

        // a new document makes the page reload; the same one does not
        server.set_document(Some(PageDocument {
            html: "<!doctype html><p>other</p>".into(),
            frame_hosts: Vec::new(),
        }));
        server.set_document(Some(PageDocument {
            html: "<!doctype html><p>other</p>".into(),
            frame_hosts: Vec::new(),
        }));
        let reload = poll(format!("{base}poll?after=3")).await;
        assert_eq!(reload, json!({"next":4,"items":[{"reload":true}]}));
        assert!(
            get(&base).await.headers()["content-security-policy"]
                .to_str()
                .unwrap()
                .contains("frame-src 'none';")
        );

        // what the page sends comes out as it is
        let body = json!({"messages":[r#"{"event":"onError","info":150}"#]});
        let sent = client
            .post(format!("{base}report"))
            .body(body.to_string())
            .send()
            .await
            .unwrap();
        assert_eq!(sent.status(), 204);
        assert_eq!(
            reports.recv().await.unwrap(),
            PageReport::Message(r#"{"event":"onError","info":150}"#.into())
        );
        let big = client
            .post(format!("{base}report"))
            .body(vec![b' '; MAX_REPORT_BYTES + 1])
            .send()
            .await
            .unwrap();
        assert_eq!(big.status(), 413);

        // a foreign Host header (DNS rebinding) is refused although the token is right
        let rebinding = client
            .get(&base)
            .header("Host", "evil.example")
            .send()
            .await
            .unwrap();
        assert_eq!(rebinding.status(), 404);

        // dropping the server closes the port
        drop(server);
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(reqwest::get(&base).await.is_err());
    }
}

#[cfg(target_family = "wasm")]
pub use browser::PageServer;
#[cfg(target_family = "wasm")]
mod browser {
    use super::*;
    use web_sys::wasm_bindgen::prelude::*;

    #[wasm_bindgen]
    extern "C" {
        #[wasm_bindgen(js_name=diddyPage)]
        fn document(id: &str, html: &str, report: &Closure<dyn Fn(Option<String>)>);
        #[wasm_bindgen(js_name=diddyPagePost)]
        fn post(id: &str, message: &str);
    }
    pub struct PageServer {
        id: String,
        report: Closure<dyn Fn(Option<String>)>,
    }
    impl PageServer {
        pub fn start() -> (Self, async_channel::Receiver<PageReport>) {
            let (tx, rx) = async_channel::bounded(REPORT_BUFFER);
            let report = Closure::new(move |text: Option<String>| {
                if text.as_ref().is_some_and(|s| s.len() > MAX_MESSAGE_BYTES) {
                    return;
                }
                let _ = tx.try_send(text.map_or(PageReport::Connected, PageReport::Message));
            });
            (
                Self {
                    id: format!("page-{}", rand::random::<u64>()),
                    report,
                },
                rx,
            )
        }
        pub fn url(&self) -> &str {
            &self.id
        }
        pub fn origin(&self) -> &str {
            "null"
        }
        pub fn set_document(&self, page: Option<PageDocument>) {
            document(
                &self.id,
                page.as_ref().map_or("", |doc| doc.html.as_ref()),
                &self.report,
            );
        }
        pub fn post(&self, message: String) {
            post(&self.id, &message)
        }
    }
    impl Drop for PageServer {
        fn drop(&mut self) {
            self.set_document(None);
        }
    }
}
