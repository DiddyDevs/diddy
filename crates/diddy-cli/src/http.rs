//! The commands over HTTP, for automations: `POST /v1/message/send` with the input as JSON. Events
//! come as a stream (`GET /v1/events`) or are posted to webhooks, and `/mcp` is for agents that
//! run elsewhere. Every request needs the token.

use std::collections::HashMap;
use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use futures_util::StreamExt as _;
use http_body_util::combinators::UnsyncBoxBody;
use http_body_util::{BodyExt, Full, Limited, StreamBody};
use hyper::body::{Frame, Incoming};
use hyper::header::{ALLOW, AUTHORIZATION, CACHE_CONTROL, CONTENT_TYPE, WWW_AUTHENTICATE};
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::{TokioIo, TokioTimer};
use rmcp::transport::streamable_http_server::session::never::NeverSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;

use crate::events::{Event, Filter};
use crate::failure::{Code, Failure, Outcome};
use crate::gateway::Gateway;
use crate::mcp::Tools;

type Body = UnsyncBoxBody<Bytes, Infallible>;

/// The largest request: a file in Base64.
const MAX_BODY: usize = 64 * 1024 * 1024;
/// How often a stream without events says that it is still there.
const KEEP_ALIVE: Duration = Duration::from_secs(20);

pub struct Server {
    pub gateway: Gateway,
    pub token: String,
    mcp: StreamableHttpService<Tools, NeverSessionManager>,
}

impl Server {
    pub fn new(gateway: Gateway, token: String) -> Self {
        let tools = Tools::new(gateway.clone());
        // Each request stands for itself. The token keeps out other websites, which is what the
        // list of hosts is for, and a server does not know by which names it is reached.
        let mut config = StreamableHttpServerConfig::default().disable_allowed_hosts();
        config.legacy_session_mode = false;
        config.json_response = true;
        let mcp = StreamableHttpService::new(
            move || Ok(tools.clone()),
            Arc::new(NeverSessionManager::default()),
            config,
        );
        Self {
            gateway,
            token,
            mcp,
        }
    }

    /// Answers until `stop` resolves.
    pub async fn listen(self, listener: TcpListener, stop: impl Future<Output = ()>) {
        let server = Arc::new(self);
        tokio::pin!(stop);
        loop {
            let (stream, _) = tokio::select! {
                () = &mut stop => return,
                accepted = listener.accept() => match accepted {
                    Ok(accepted) => accepted,
                    Err(err) => {
                        tracing::warn!("cannot accept a connection: {err}");
                        // Out of file descriptors, this would otherwise spin.
                        tokio::time::sleep(Duration::from_millis(100)).await;
                        continue;
                    }
                },
            };
            let server = server.clone();
            tokio::spawn(async move {
                let answer = service_fn(move |request| {
                    let server = server.clone();
                    async move { Ok::<_, Infallible>(server.answer(request).await) }
                });
                let served = hyper::server::conn::http1::Builder::new()
                    .timer(TokioTimer::new())
                    .header_read_timeout(Duration::from_secs(30))
                    .serve_connection(TokioIo::new(stream), answer);
                if let Err(err) = served.await {
                    tracing::debug!("a connection ended early: {err}");
                }
            });
        }
    }

    async fn answer(&self, request: Request<Incoming>) -> Response<Body> {
        let path = request.uri().path().to_owned();
        if path == "/healthz" {
            return text(StatusCode::OK, "ok");
        }
        if !self.knows(&request) {
            let mut refused = failure(
                StatusCode::UNAUTHORIZED,
                &Failure::new(Code::NotAllowed, "Send the token: Authorization: Bearer …"),
            );
            refused
                .headers_mut()
                .insert(WWW_AUTHENTICATE, "Bearer".parse().expect("a plain word"));
            return refused;
        }
        if path == "/mcp" {
            return self.mcp.handle(request).await.map(BodyExt::boxed_unsync);
        }
        let get = request.method() == Method::GET;
        match path.as_str() {
            "/openapi.json" if get => json_body(StatusCode::OK, &openapi(&self.gateway)),
            "/v1/commands" if get => {
                let commands: Vec<_> = self.gateway.commands().map(crate::describe).collect();
                json_body(StatusCode::OK, &commands.into())
            }
            "/v1/events" if get => self.events(&request).await,
            _ => match path.strip_prefix("/v1/").map(|name| name.replace('/', ".")) {
                Some(_) if request.method() != Method::POST => {
                    let mut refused = failure(
                        StatusCode::METHOD_NOT_ALLOWED,
                        &Failure::invalid("Commands are run with POST."),
                    );
                    refused
                        .headers_mut()
                        .insert(ALLOW, "POST".parse().expect("a plain word"));
                    refused
                }
                Some(name) => match self.run(&name, request).await {
                    Ok(result) => json_body(StatusCode::OK, &result),
                    Err(why) => failure(status(&why), &why),
                },
                None => failure(
                    StatusCode::NOT_FOUND,
                    &Failure::new(Code::NotFound, "See /openapi.json for what there is."),
                ),
            },
        }
    }

    fn knows(&self, request: &Request<Incoming>) -> bool {
        let given = request.headers().get(AUTHORIZATION);
        let given = given.and_then(|value| value.to_str().ok());
        is_bearer(given, &self.token)
    }

    async fn run(&self, name: &str, request: Request<Incoming>) -> Outcome {
        let account = query(request.uri().query()).remove("account");
        let body = Limited::new(request.into_body(), MAX_BODY)
            .collect()
            .await
            .map_err(|err| Failure::invalid(format!("The request could not be read: {err}")))?
            .to_bytes();
        let input = if body.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&body)
                .map_err(|err| Failure::invalid(format!("The body is no JSON: {err}")))?
        };
        self.gateway.call(name, account, input).await
    }

    /// Server-sent events. `Last-Event-ID`, which browsers and libraries send when they connect
    /// again, goes on where the stream broke off.
    async fn events(&self, request: &Request<Incoming>) -> Response<Body> {
        let mut query = query(request.uri().query());
        let last = request.headers().get("last-event-id");
        let last = last.and_then(|id| id.to_str().ok()).map(str::to_owned);
        let after = last.or_else(|| query.remove("after"));
        let account = query.remove("account");
        if account.is_some() && self.gateway.account.is_some() && account != self.gateway.account {
            let why = Failure::new(Code::NotAllowed, "Diddy was started for one account only.");
            return failure(status(&why), &why);
        }
        let filter = match filter_of(&query) {
            Ok(filter) => filter,
            Err(why) => return failure(status(&why), &why),
        };
        let account = account.or_else(|| self.gateway.account.clone());
        let events = self.gateway.client.watch(account, filter, after);
        let stream = futures_util::stream::unfold(events, |mut events| async move {
            let next = tokio::time::timeout(KEEP_ALIVE, events.recv()).await;
            let text = match next {
                Err(_) => ":\n\n".to_owned(),
                Ok(Some(Ok(event))) => sse(&event),
                Ok(Some(Err(why))) => format!("event: error\ndata: {}\n\n", json!(why)),
                Ok(None) => return None,
            };
            Some((text, events))
        });
        let body = StreamBody::new(stream.map(|text| Ok(Frame::data(Bytes::from(text)))));
        let mut response = Response::new(body.boxed_unsync());
        let headers = response.headers_mut();
        headers.insert(CONTENT_TYPE, "text/event-stream".parse().expect("a type"));
        headers.insert(CACHE_CONTROL, "no-cache".parse().expect("a plain word"));
        response
    }
}

fn sse(event: &Event) -> String {
    let data = serde_json::to_string(event).unwrap_or_default();
    let kind = json!(event.kind);
    let kind = kind.as_str().unwrap_or("message");
    format!("id: {}\nevent: {kind}\ndata: {data}\n\n", event.cursor)
}

fn is_bearer(header: Option<&str>, token: &str) -> bool {
    header
        .and_then(|header| header.split_once(' '))
        .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer"))
        .is_some_and(|(_, given)| crate::instance::same_token(given.trim(), token))
}

fn query(query: Option<&str>) -> HashMap<String, String> {
    let pairs = query.unwrap_or_default().split('&');
    let pairs = pairs.filter(|pair| !pair.is_empty()).map(|pair| {
        let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
        (decoded(name), decoded(value))
    });
    pairs.collect()
}

/// `%21a%3Ax` and `a+b` as they were meant.
fn decoded(text: &str) -> String {
    let mut bytes = Vec::with_capacity(text.len());
    let mut rest = text.as_bytes();
    while let [first, after @ ..] = rest {
        rest = after;
        let hex = after.get(..2).and_then(|hex| std::str::from_utf8(hex).ok());
        match (first, hex.and_then(|hex| u8::from_str_radix(hex, 16).ok())) {
            (b'%', Some(byte)) => {
                bytes.push(byte);
                rest = &after[2..];
            }
            (b'+', _) => bytes.push(b' '),
            _ => bytes.push(*first),
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

fn filter_of(query: &HashMap<String, String>) -> Outcome<Filter> {
    let on = |name: &str| query.get(name).is_some_and(|value| value != "false");
    let kinds: Vec<_> = query
        .get("kinds")
        .map(|kinds| kinds.split(',').map(str::trim).collect())
        .unwrap_or_default();
    let kinds = serde_json::from_value(json!(kinds))
        .map_err(|err| Failure::invalid(format!("kinds: {err}")))?;
    Ok(Filter {
        room: query.get("room").cloned(),
        for_me: on("for_me"),
        from: query.get("from").cloned(),
        kinds,
        include_own: on("include_own"),
    })
}

fn status(why: &Failure) -> StatusCode {
    StatusCode::from_u16(why.code.http_status()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR)
}

fn full(bytes: impl Into<Bytes>) -> Body {
    Full::new(bytes.into()).boxed_unsync()
}

fn text(status: StatusCode, text: &'static str) -> Response<Body> {
    let mut response = Response::new(full(text));
    *response.status_mut() = status;
    response
}

fn json_body(status: StatusCode, value: &Value) -> Response<Body> {
    let mut response = Response::new(full(value.to_string()));
    *response.status_mut() = status;
    let json = "application/json".parse().expect("a type");
    response.headers_mut().insert(CONTENT_TYPE, json);
    response
}

fn failure(status: StatusCode, why: &Failure) -> Response<Body> {
    json_body(status, &json!({ "error": why }))
}

/// The interface as OpenAPI 3.1, whose schemas are JSON Schema as ours.
fn openapi(gateway: &Gateway) -> Value {
    let answers = json!({
        "200": {
            "description": "Done",
            "content": { "application/json": { "schema": {} } },
        },
        "default": {
            "description": "It did not work",
            "content": { "application/json": { "schema": { "$ref": "#/components/schemas/Error" } } },
        },
    });
    let account = json!({
        "name": "account",
        "in": "query",
        "description": "The Matrix ID of another account than the default one",
        "schema": { "type": "string" },
    });
    let mut paths = serde_json::Map::new();
    for command in gateway.commands() {
        let path = format!("/v1/{}", command.name.replace('.', "/"));
        let run = json!({
            "operationId": command.tool(),
            "summary": command.about,
            "tags": [command.words().next()],
            "parameters": [account],
            "requestBody": { "content": { "application/json": { "schema": command.schema } } },
            "responses": answers,
        });
        paths.insert(path, json!({ "post": run }));
    }
    let parameter = |name: &str, about: &str| json!({ "name": name, "in": "query", "description": about, "schema": { "type": "string" } });
    paths.insert(
        "/v1/events".into(),
        json!({ "get": {
            "operationId": "events",
            "summary": "What happens, as server-sent events; goes on after `Last-Event-ID`",
            "parameters": [
                account,
                parameter("room", "Only this room"),
                parameter("for_me", "`true`: only what names the account, and direct chats"),
                parameter("from", "Only what this person does"),
                parameter("kinds", "Only these kinds, separated by commas"),
                parameter("include_own", "`true`: also what the account itself does"),
                parameter("after", "The cursor to go on from"),
            ],
            "responses": { "200": {
                "description": "The stream",
                "content": { "text/event-stream": {} },
            } },
        } }),
    );
    json!({
        "openapi": "3.1.0",
        "info": { "title": "Diddy", "version": env!("CARGO_PKG_VERSION") },
        "security": [{ "token": [] }],
        "paths": paths,
        "components": {
            "securitySchemes": { "token": { "type": "http", "scheme": "bearer" } },
            "schemas": { "Error": {
                "type": "object",
                "properties": { "error": {
                    "type": "object",
                    "properties": {
                        "code": { "type": "string" },
                        "message": { "type": "string" },
                    },
                } },
            } },
        },
    })
}

/// Asks the server at `address` whether it is well: the health check of the container, which has no
/// other program that could.
pub async fn check(address: &str) -> Outcome<()> {
    let sick = |why: String| Failure::new(Code::Failed, format!("{address}: {why}"));
    let ask = async {
        // What listens on all interfaces is asked on this computer's own.
        let mut address = tokio::net::lookup_host(address)
            .await?
            .next()
            .ok_or(std::io::ErrorKind::AddrNotAvailable)?;
        if address.ip().is_unspecified() {
            address.set_ip(match address {
                SocketAddr::V4(_) => std::net::Ipv4Addr::LOCALHOST.into(),
                SocketAddr::V6(_) => std::net::Ipv6Addr::LOCALHOST.into(),
            });
        }
        let mut stream = tokio::net::TcpStream::connect(address).await?;
        stream
            .write_all(b"GET /healthz HTTP/1.1\r\nhost: localhost\r\nconnection: close\r\n\r\n")
            .await?;
        let mut answer = String::new();
        stream.read_to_string(&mut answer).await?;
        Ok::<_, std::io::Error>(answer)
    };
    match tokio::time::timeout(Duration::from_secs(4), ask).await {
        Ok(Ok(answer)) if answer.starts_with("HTTP/1.1 200 ") => Ok(()),
        Ok(Ok(_)) => Err(sick("something else answers there".into())),
        Ok(Err(err)) => Err(sick(err.to_string())),
        Err(_) => Err(sick("no answer".into())),
    }
}

/// Whether anybody but this computer can reach the address.
pub fn is_public(address: &SocketAddr) -> bool {
    !address.ip().is_loopback()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events::EventKind;
    use crate::gateway::tests::nowhere;

    #[test]
    fn only_the_token_opens() {
        assert!(is_bearer(Some("Bearer abc"), "abc"));
        assert!(is_bearer(Some("bearer abc"), "abc"));
        for wrong in [
            None,
            Some("Bearer abd"),
            Some("abc"),
            Some("Basic abc"),
            Some("Bearer "),
        ] {
            assert!(!is_bearer(wrong, "abc"), "{wrong:?}");
        }
    }

    #[test]
    fn a_filter_is_read_from_the_address() {
        let query = query(Some(
            "room=%21a%3Ax&for_me=true&kinds=message,call&from=%40b%3Ax",
        ));
        let filter = filter_of(&query).unwrap();
        assert_eq!(filter.room.as_deref(), Some("!a:x"));
        assert_eq!(filter.from.as_deref(), Some("@b:x"));
        assert!(filter.for_me && !filter.include_own);
        assert_eq!(filter.kinds, [EventKind::Message, EventKind::Call]);
        assert!(filter_of(&super::query(Some("kinds=nonsense"))).is_err());
        assert_eq!(filter_of(&super::query(None)).unwrap(), Filter::default());
    }

    #[test]
    fn addresses_are_decoded() {
        assert_eq!(decoded("a+b%20c%C3%BC"), "a b cü");
        assert_eq!(decoded("100%"), "100%");
        assert_eq!(decoded("%zz"), "%zz");
    }

    #[test]
    fn the_description_has_what_is_allowed() {
        let paths = |words: &[&str]| openapi(&nowhere(words, None))["paths"].clone();
        let default = paths(&[]);
        assert!(default["/v1/message/send"]["post"]["requestBody"].is_object());
        assert!(default.get("/v1/stream/start").is_none());
        assert!(paths(&["media"]).get("/v1/stream/start").is_some());
        assert!(default.get("/v1/login/password").is_none());
    }

    #[test]
    fn an_event_is_one_block_of_the_stream() {
        let event = Event {
            cursor: "a-7".into(),
            kind: EventKind::CallEnded,
            account: "@me:x".into(),
            room_id: None,
            room_name: None,
            for_me: false,
            own: false,
            data: json!({ "text": "two\nlines" }),
            gap: false,
        };
        let block = sse(&event);
        assert!(block.starts_with("id: a-7\nevent: call_ended\ndata: {"));
        assert_eq!(block.matches('\n').count(), 4);
    }
}
