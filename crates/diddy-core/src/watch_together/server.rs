//! The player page, served by Diddy itself on 127.0.0.1.
//!
//! GPUI cannot show web pages, and the YouTube iframe needs a real http origin, so the page
//! (`player.html`) comes from a small local server: `http://127.0.0.1:<port>/<token>/`. The
//! random token in the path keeps other local processes and web sites from driving it; every
//! other request is answered with 404. The page runs in a webview embedded in the call window
//! or in the default browser and is a dumb pipe, all decisions are Rust's.
//!
//! Protocol (JSON), all paths below `/<token>/`:
//!
//! * `GET ` the page.
//! * `GET poll` the first request of a page (no `after`) answers at once with
//!   `{"next":N,"commands":[]}` and reports [`PlayerReport::Connected`]. Then the page asks
//!   `GET poll?after=N`, which waits up to 25 s for commands newer than `N` and answers
//!   `{"next":M,"commands":[{"cmd":"load","embed_url":..,"watch_url":..} | {"cmd":"unload"} |
//!   {"cmd":"post","message":"<IFrame API message>"} | {"cmd":"error","text":..} |
//!   {"cmd":"clear_error"}]}`.
//! * `POST report` with `{"reports":[{"kind":"message","data":"<message of the iframe>"}]}`
//!   answers 204; the iframe's messages become [`PlayerReport::Message`], unread: the watch
//!   together plugin reads them.

use std::collections::VecDeque;
use std::io;
use std::net::{Ipv4Addr, SocketAddr, TcpListener as StdTcpListener};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use bytes::Bytes;
use http_body_util::{BodyExt as _, Full, Limited};
use hyper::body::Incoming;
use hyper::header::{self, HeaderValue};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::{TokioIo, TokioTimer};
use rand::Rng as _;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::runtime::Handle;
use tokio::sync::watch;
use tokio::task::{JoinHandle, JoinSet};

use super::youtube::{LISTENED_EVENTS, build_embed_url, player_command, watch_url};

const PAGE: &str = include_str!("player.html");
const POLL_WAIT: Duration = Duration::from_secs(25);
const MAX_QUEUE: usize = 512;
const MAX_REPORT_BYTES: usize = 512 * 1024;
/// A message of the player longer than this is none of the IFrame API's.
const MAX_MESSAGE_BYTES: usize = 100_000;
const REPORT_BUFFER: usize = 1024;

/// What the player is told to do (what the plugin asked for with `player`).
#[derive(Clone, Debug, PartialEq)]
pub enum PlayerCommand {
    /// Show this video from `start` seconds on and forget the previous one.
    Load {
        video_id: String,
        start: f64,
    },
    /// Remove the video; the page goes dark and silent.
    Unload,
    /// Ask the player for its events; once, after it answered the first time.
    Listen,
    Play,
    Pause,
    SeekTo(f64),
    SetRate(f64),
    /// 0..=100
    SetVolume(u8),
    Mute,
    Unmute,
    /// A quality name of the IFrame API (a hint at most).
    SetQuality(String),
    /// Show a readable error over the video.
    ShowError(String),
    ClearError,
}

/// What the player tells us.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlayerReport {
    /// A page started listening (opened or reloaded): it shows nothing yet.
    Connected,
    /// A message of the YouTube player, as it posted it.
    Message(String),
}

/// A command as the page receives it.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub(super) enum PageCommand {
    Load {
        embed_url: String,
        watch_url: String,
    },
    Unload,
    Post {
        message: String,
    },
    Error {
        text: String,
    },
    ClearError,
}

#[derive(Deserialize)]
struct ReportBody {
    reports: Vec<PageReport>,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum PageReport {
    Message {
        data: String,
    },
    #[serde(other)]
    Unknown,
}

fn post(func: &str, args: &[Value]) -> PageCommand {
    PageCommand::Post {
        message: player_command(func, args),
    }
}

/// How a command reaches the page (and the IFrame API behind it). `origin` is the page's,
/// which the embedded player needs to answer; a video id that is none loads nothing.
pub(super) fn page_commands(command: &PlayerCommand, origin: &str) -> Vec<PageCommand> {
    match command {
        PlayerCommand::Load { video_id, start } => build_embed_url(video_id, origin, *start)
            .map(|embed_url| PageCommand::Load {
                embed_url,
                watch_url: watch_url(video_id),
            })
            .into_iter()
            .collect(),
        PlayerCommand::Unload => vec![PageCommand::Unload],
        PlayerCommand::Listen => LISTENED_EVENTS
            .iter()
            .map(|name| post("addEventListener", &[json!(name)]))
            .collect(),
        PlayerCommand::Play => vec![post("playVideo", &[])],
        PlayerCommand::Pause => vec![post("pauseVideo", &[])],
        PlayerCommand::SeekTo(seconds) => vec![post("seekTo", &[json!(seconds), json!(true)])],
        PlayerCommand::SetRate(rate) => vec![post("setPlaybackRate", &[json!(rate)])],
        PlayerCommand::SetVolume(volume) => vec![post("setVolume", &[json!(volume)])],
        PlayerCommand::Mute => vec![post("mute", &[])],
        PlayerCommand::Unmute => vec![post("unMute", &[])],
        PlayerCommand::SetQuality(quality) => {
            vec![post("setPlaybackQuality", &[json!(quality)])]
        }
        PlayerCommand::ShowError(text) => vec![PageCommand::Error { text: text.clone() }],
        PlayerCommand::ClearError => vec![PageCommand::ClearError],
    }
}

fn reports_of(body: &[u8]) -> Vec<PlayerReport> {
    let Ok(body) = serde_json::from_slice::<ReportBody>(body) else {
        return Vec::new();
    };
    body.reports
        .iter()
        .filter_map(|report| match report {
            PageReport::Message { data } => {
                (data.len() <= MAX_MESSAGE_BYTES).then(|| PlayerReport::Message(data.clone()))
            }
            PageReport::Unknown => None,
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
    Poll { after: Option<u64> },
    Report,
}

/// `None` for everything that is not ours: a wrong token, an unknown path or method.
fn route(method: &Method, path: &str, query: Option<&str>, token: &str) -> Option<Route> {
    let (given, rest) = path.strip_prefix('/')?.split_once('/')?;
    if !same_token(given, token) {
        return None;
    }
    match (method, rest) {
        (&Method::GET, "") => Some(Route::Page),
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
    /// Number of the last command.
    last: u64,
    items: VecDeque<(u64, Value)>,
}

struct ServerState {
    token: String,
    host: String,
    queue: Mutex<Queue>,
    last: watch::Sender<u64>,
    reports: async_channel::Sender<PlayerReport>,
}

impl ServerState {
    fn push(&self, commands: Vec<PageCommand>) {
        let mut queue = self.queue.lock().unwrap_or_else(PoisonError::into_inner);
        for command in commands {
            queue.last += 1;
            let number = queue.last;
            queue
                .items
                .push_back((number, serde_json::to_value(command).unwrap_or(Value::Null)));
            if queue.items.len() > MAX_QUEUE {
                queue.items.pop_front();
            }
        }
        self.last.send_replace(queue.last);
    }

    /// The commands after `after` and the number to ask from next time.
    fn since(&self, after: u64) -> (u64, Vec<Value>) {
        let queue = self.queue.lock().unwrap_or_else(PoisonError::into_inner);
        let commands = queue
            .items
            .iter()
            .filter(|(number, _)| *number > after)
            .map(|(_, command)| command.clone())
            .collect();
        (queue.last.max(after), commands)
    }

    async fn poll(&self, after: Option<u64>) -> Value {
        let after = match after {
            Some(after) => after,
            None => {
                let _ = self.reports.try_send(PlayerReport::Connected);
                // A page that starts over does not want what happened before.
                let last = self
                    .queue
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .last;
                return json!({"next": last, "commands": []});
            }
        };
        let mut changes = self.last.subscribe();
        let _ = tokio::time::timeout(POLL_WAIT, changes.wait_for(|last| *last > after)).await;
        let (next, commands) = self.since(after);
        json!({"next": next, "commands": commands})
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
            Some(Route::Page) => {
                let mut response = Response::new(Full::new(Bytes::from_static(PAGE.as_bytes())));
                response.headers_mut().insert(
                    header::CONTENT_TYPE,
                    HeaderValue::from_static("text/html; charset=utf-8"),
                );
                response.headers_mut().insert(
                    header::CONTENT_SECURITY_POLICY,
                    HeaderValue::from_static(
                        "default-src 'none'; script-src 'unsafe-inline'; \
                         style-src 'unsafe-inline'; connect-src 'self'; \
                         frame-src https://www.youtube-nocookie.com; \
                         base-uri 'none'; form-action 'none'",
                    ),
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
        response
    }
}

fn status(code: StatusCode) -> Response<Full<Bytes>> {
    let mut response = Response::new(Full::default());
    *response.status_mut() = code;
    response
}

fn json_response(value: &Value) -> Response<Full<Bytes>> {
    let mut response = Response::new(Full::new(Bytes::from(value.to_string())));
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    response
}

/// The running server. Dropping it stops it, and the connections with it.
pub struct PlayerServer {
    url: String,
    origin: String,
    state: Arc<ServerState>,
    task: JoinHandle<()>,
}

impl PlayerServer {
    /// Starts listening on a free port of 127.0.0.1 (and nothing else). The receiver gets what
    /// the player reports.
    pub fn start(runtime: &Handle) -> io::Result<(Self, async_channel::Receiver<PlayerReport>)> {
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

    /// `http://127.0.0.1:<port>`, what the embedded player must be told as its origin.
    pub fn origin(&self) -> &str {
        &self.origin
    }

    pub fn send(&self, command: &PlayerCommand) {
        self.state.push(page_commands(command, &self.origin));
    }
}

impl Drop for PlayerServer {
    fn drop(&mut self) {
        // Ends the accept loop; its connections go with its `JoinSet`.
        self.task.abort();
    }
}

async fn serve(listener: TcpListener, state: Arc<ServerState>) {
    let mut connections = JoinSet::new();
    loop {
        let stream = match listener.accept().await {
            Ok((stream, _)) => stream,
            Err(error) => {
                tracing::warn!("watch together: cannot accept a connection: {error}");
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
                tracing::debug!("watch together: connection ended: {error}");
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::watch_together::youtube::LISTENING_MESSAGE;

    #[test]
    fn the_page_knows_the_listening_message() {
        // The page is not generated, so its copy of the handshake is checked here.
        assert!(PAGE.contains(LISTENING_MESSAGE));
        assert!(PAGE.contains("poll") && PAGE.contains("report"));
    }

    #[test]
    fn only_the_right_token_gets_a_route() {
        let get = |path, query| route(&Method::GET, path, query, "secret");
        assert_eq!(get("/secret/", None), Some(Route::Page));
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
    fn commands_map_to_the_iframe_api() {
        let posted = |command: &PlayerCommand| -> Vec<Value> {
            page_commands(command, "")
                .into_iter()
                .map(|c| match c {
                    PageCommand::Post { message } => serde_json::from_str(&message).unwrap(),
                    other => panic!("not a post: {other:?}"),
                })
                .collect()
        };
        let call = |func: &str, args: Value| json!({"event":"command","func":func,"args":args,"id":1,"channel":"widget"});
        assert_eq!(posted(&PlayerCommand::Play), [call("playVideo", json!([]))]);
        assert_eq!(
            posted(&PlayerCommand::Pause),
            [call("pauseVideo", json!([]))]
        );
        assert_eq!(
            posted(&PlayerCommand::SeekTo(12.5)),
            [call("seekTo", json!([12.5, true]))]
        );
        assert_eq!(
            posted(&PlayerCommand::SetRate(1.5)),
            [call("setPlaybackRate", json!([1.5]))]
        );
        assert_eq!(
            posted(&PlayerCommand::SetVolume(40)),
            [call("setVolume", json!([40]))]
        );
        assert_eq!(posted(&PlayerCommand::Mute), [call("mute", json!([]))]);
        assert_eq!(posted(&PlayerCommand::Unmute), [call("unMute", json!([]))]);
        assert_eq!(
            posted(&PlayerCommand::SetQuality("hd720".into())),
            [call("setPlaybackQuality", json!(["hd720"]))]
        );
        let listen = posted(&PlayerCommand::Listen);
        assert_eq!(listen.len(), 4);
        assert_eq!(
            listen[0],
            call("addEventListener", json!(["onStateChange"]))
        );
    }

    #[test]
    fn page_commands_have_the_wire_shape_the_page_reads() {
        let load = PlayerCommand::Load {
            video_id: "dQw4w9WgXcQ".into(),
            start: 5.0,
        };
        let page = |command: &PlayerCommand| {
            serde_json::to_value(page_commands(command, "http://127.0.0.1:1")).unwrap()
        };
        let wire = page(&load);
        assert_eq!(wire[0]["cmd"], "load");
        let embed = wire[0]["embed_url"].as_str().unwrap();
        assert!(embed.contains("/embed/dQw4w9WgXcQ?"));
        assert!(embed.contains("start=5"));
        assert!(embed.contains("origin=http%3A%2F%2F127.0.0.1%3A1"));
        assert_eq!(
            wire[0]["watch_url"],
            "https://www.youtube.com/watch?v=dQw4w9WgXcQ"
        );
        assert_eq!(page(&PlayerCommand::Unload), json!([{"cmd":"unload"}]));
        assert_eq!(
            page(&PlayerCommand::ShowError("x".into())),
            json!([{"cmd":"error","text":"x"}])
        );
        assert_eq!(
            page(&PlayerCommand::ClearError),
            json!([{"cmd":"clear_error"}])
        );
        let bad = PlayerCommand::Load {
            video_id: "bad".into(),
            start: 0.0,
        };
        assert_eq!(page(&bad), json!([]));
    }

    #[test]
    fn reports_keep_only_what_the_player_said() {
        let state = r#"{"event":"onStateChange","info":1}"#;
        let body = json!({"reports":[
            {"kind":"message","data":state},
            {"kind":"message","data":"x".repeat(MAX_MESSAGE_BYTES + 1)},
            {"kind":"future"},
        ]});
        assert_eq!(
            reports_of(body.to_string().as_bytes()),
            [PlayerReport::Message(state.into())]
        );
        assert!(reports_of(b"not json").is_empty());
        assert!(reports_of(br#"{"reports":"x"}"#).is_empty());
    }

    async fn get(url: &str) -> reqwest::Response {
        reqwest::get(url).await.unwrap()
    }

    #[tokio::test]
    async fn the_server_serves_the_page_and_the_conversation() {
        let (server, reports) = PlayerServer::start(&Handle::current()).unwrap();
        let base = server.url().to_owned();
        assert!(base.starts_with("http://127.0.0.1:"));
        assert!(server.origin().starts_with("http://127.0.0.1:"));

        let page = get(&base).await;
        assert_eq!(page.status(), 200);
        assert!(
            page.headers()["content-security-policy"]
                .to_str()
                .unwrap()
                .contains("frame-src")
        );
        assert!(page.text().await.unwrap().contains("<iframe"));

        // no token, a wrong one, a wrong method
        let root = server.origin().to_owned();
        assert_eq!(get(&format!("{root}/")).await.status(), 404);
        assert_eq!(get(&format!("{root}/wrong/")).await.status(), 404);
        assert_eq!(get(&format!("{base}nothing")).await.status(), 404);
        let client = reqwest::Client::new();
        assert_eq!(client.post(&base).send().await.unwrap().status(), 404);

        // the first poll starts over and tells Diddy that a page is there
        let first: Value = get(&format!("{base}poll")).await.json().await.unwrap();
        assert_eq!(first, json!({"next":0,"commands":[]}));
        assert_eq!(reports.recv().await.unwrap(), PlayerReport::Connected);

        // a command reaches a waiting poll, in order
        let waiting = tokio::spawn({
            let url = format!("{base}poll?after=0");
            async move { get(&url).await.json::<Value>().await.unwrap() }
        });
        tokio::time::sleep(Duration::from_millis(100)).await;
        server.send(&PlayerCommand::Pause);
        server.send(&PlayerCommand::Mute);
        let answer = tokio::time::timeout(Duration::from_secs(5), waiting)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(answer["next"], 2);
        assert_eq!(answer["commands"].as_array().unwrap().len(), 2);
        // commands that are already there come at once, and only the newer ones
        let later: Value = get(&format!("{base}poll?after=1"))
            .await
            .json()
            .await
            .unwrap();
        assert_eq!(later["commands"].as_array().unwrap().len(), 1);
        assert_eq!(later["next"], 2);
        // a page that starts over gets none of the old commands
        let again: Value = get(&format!("{base}poll")).await.json().await.unwrap();
        assert_eq!(again, json!({"next":2,"commands":[]}));
        assert_eq!(reports.recv().await.unwrap(), PlayerReport::Connected);

        // what the page reports comes out as it is
        let body =
            json!({"reports":[{"kind":"message","data":r#"{"event":"onError","info":150}"#}]});
        let sent = client
            .post(format!("{base}report"))
            .body(body.to_string())
            .send()
            .await
            .unwrap();
        assert_eq!(sent.status(), 204);
        assert_eq!(
            reports.recv().await.unwrap(),
            PlayerReport::Message(r#"{"event":"onError","info":150}"#.into())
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
