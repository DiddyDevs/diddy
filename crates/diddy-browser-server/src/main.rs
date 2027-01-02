//! Serves Diddy's browser client: the files of `DIDDY_BROWSER_DIR` (default `/app`), held in
//! memory, and `/config.json` with the preset `DIDDY_HOMESERVER`.
//!
//! Listens on `PORT` (default 8080) on all interfaces; `/healthz` answers `ok`.
//! `diddy-browser-server --health` asks that of the server running on `PORT` and exits with 0 or
//! 1: the container health check, as the image has no shell or curl.
//! `diddy-browser-server --compress <dir>` replaces the files worth it with a `.br`, which is
//! what browsers get; the image build runs it.
//! `diddy-browser-server --push-gateway` is the push gateway instead (see `push.rs`), on `PORT`
//! (default 8081); `--vapid-keys` prints a new key pair for it.

// A server has no proxy of a user's, and reqwest follows the environment by itself.
#![allow(clippy::disallowed_methods)]

mod body;
mod files;
mod myinstants;
mod push;
mod rules;
mod site;

use std::convert::Infallible;
use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context as _;
use http_body_util::Either;
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Request, Response};
use hyper_util::rt::{TokioIo, TokioTimer};
use hyper_util::server::graceful::GracefulShutdown;
use tokio::net::TcpListener;
use tracing_subscriber::EnvFilter;

use crate::body::Body;
use crate::site::Site;

/// How long the requests that are being answered may take once the server is stopped. Docker kills
/// a container after ten seconds.
const LAST_ANSWERS: Duration = Duration::from_secs(8);

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let arguments: Vec<OsString> = std::env::args_os().skip(1).collect();
    match arguments.as_slice() {
        [] => {}
        [flag] if flag == "--health" => {
            let healthy = health(port(8080)?).await.unwrap_or(false);
            std::process::exit(if healthy { 0 } else { 1 });
        }
        [flag, directory] if flag == "--compress" => {
            return files::compress(&PathBuf::from(directory));
        }
        [flag] if flag == "--push-gateway" => return push_gateway().await,
        [flag] if flag == "--vapid-keys" => {
            #[allow(clippy::print_stdout)]
            {
                println!("{}", push::new_keys());
            }
            return Ok(());
        }
        _ => anyhow::bail!(
            "usage: diddy-browser-server [--health | --compress <dir> | --push-gateway | --vapid-keys]"
        ),
    }

    let port = port(8080)?;
    let directory =
        std::env::var_os("DIDDY_BROWSER_DIR").map_or_else(|| "/app".into(), PathBuf::from);
    let homeserver = match std::env::var("DIDDY_HOMESERVER") {
        Ok(value) => rules::homeserver(&value)
            .map_err(anyhow::Error::msg)
            .context("DIDDY_HOMESERVER")?,
        Err(std::env::VarError::NotPresent) => None,
        Err(error) => return Err(error).context("DIDDY_HOMESERVER"),
    };
    let site = Site::load(&directory, homeserver.as_deref())?;

    listen(port, Service::Client(site)).await
}

async fn push_gateway() -> anyhow::Result<()> {
    let setting = |name: &str| std::env::var(name).with_context(|| name.to_owned());
    let gateway = push::Gateway::new(
        &setting("VAPID_CONTACT")?,
        &setting("VAPID_PUBLIC_KEY")?,
        &setting("VAPID_PRIVATE_KEY")?,
    )?;
    listen(port(8081)?, Service::Push(Box::new(gateway))).await
}

async fn listen(port: u16, service: Service) -> anyhow::Result<()> {
    let listener = TcpListener::bind(("0.0.0.0", port))
        .await
        .with_context(|| format!("cannot listen on port {port}"))?;
    tracing::info!("diddy-browser-server listening on :{port}");
    serve(listener, Arc::new(service), shutdown()).await;
    Ok(())
}

fn port(otherwise: u16) -> anyhow::Result<u16> {
    match std::env::var("PORT") {
        Ok(port) => port.parse().context("PORT is not a port number"),
        Err(_) => Ok(otherwise),
    }
}

/// What this process serves.
enum Service {
    Client(Site),
    Push(Box<push::Gateway>),
}

impl Service {
    async fn respond(&self, request: Request<Incoming>) -> Response<Body> {
        match self {
            Self::Client(_) if request.uri().path().starts_with("/myinstants/") => {
                myinstants::respond(request).await.map(Either::Left)
            }
            Self::Client(site) => site.respond(&request),
            Self::Push(gateway) => gateway.respond(request).await.map(Either::Left),
        }
    }
}

/// Answers connections until `shutdown` resolves, and then ends what it is answering, unless that
/// takes too long.
async fn serve(listener: TcpListener, service: Arc<Service>, shutdown: impl Future<Output = ()>) {
    let connections = GracefulShutdown::new();
    tokio::pin!(shutdown);
    loop {
        let (stream, _) = tokio::select! {
            accepted = listener.accept() => match accepted {
                Ok(accepted) => accepted,
                Err(error) => {
                    tracing::warn!("cannot accept a connection: {error}");
                    // Out of file descriptors, this would otherwise spin.
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    continue;
                }
            },
            () = &mut shutdown => break,
        };
        let service = Arc::clone(&service);
        let answer = service_fn(move |request| {
            let service = Arc::clone(&service);
            async move { Ok::<_, Infallible>(service.respond(request).await) }
        });
        let connection = http1::Builder::new()
            .timer(TokioTimer::new())
            .header_read_timeout(Duration::from_secs(10))
            .serve_connection(TokioIo::new(stream), answer);
        let connection = connections.watch(connection);
        tokio::spawn(async move {
            if let Err(error) = connection.await {
                tracing::debug!("connection ended: {error}");
            }
        });
    }
    tracing::info!("shutting down");
    // Whoever comes now is refused at once.
    drop(listener);
    if tokio::time::timeout(LAST_ANSWERS, connections.shutdown())
        .await
        .is_err()
    {
        tracing::warn!("a request takes too long to wait for its end");
    }
}

/// Whether the server on `port` answers `/healthz` with 200 within five seconds.
async fn health(port: u16) -> anyhow::Result<bool> {
    let response = request(port, "GET /healthz HTTP/1.1\r\nHost: localhost\r\n");
    let response = tokio::time::timeout(Duration::from_secs(5), response).await??;
    Ok(rules::is_ok_response(&response))
}

/// Sends the head of one request to the server on `port` and reads the whole answer.
async fn request(port: u16, head: &str) -> std::io::Result<Vec<u8>> {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port)).await?;
    stream
        .write_all(format!("{head}Connection: close\r\n\r\n").as_bytes())
        .await?;
    let mut response = Vec::new();
    stream.read_to_end(&mut response).await?;
    Ok(response)
}

/// Resolves on Ctrl-C and, on Unix, on SIGTERM (`docker stop`).
async fn shutdown() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        if let Ok(mut terminate) = signal(SignalKind::terminate()) {
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {}
                _ = terminate.recv() => {}
            }
            return;
        }
    }
    let _ = tokio::signal::ctrl_c().await;
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    #[tokio::test]
    async fn serves_a_directory_over_tcp() {
        let directory = tempfile::tempdir().expect("directory");
        let script = "export const diddy = 1;\n".repeat(200);
        fs::write(directory.path().join("index.html"), "<!doctype html>").expect("write");
        fs::write(directory.path().join("diddy.js"), &script).expect("write");
        fs::write(directory.path().join("plugin.html"), "plugin").expect("write");
        files::compress(directory.path()).expect("compress");
        assert!(directory.path().join("diddy.js.br").is_file());
        assert!(!directory.path().join("diddy.js").exists());
        // Too small to be worth it.
        assert!(!directory.path().join("index.html.br").exists());

        let site = Site::load(directory.path(), Some("example.org")).expect("site");
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.expect("bind");
        let port = listener.local_addr().expect("address").port();
        tokio::spawn(serve(
            listener,
            Arc::new(Service::Client(site)),
            std::future::pending(),
        ));

        let ask = async |line: &str, headers: &str| {
            let head = format!("{line} HTTP/1.1\r\nHost: localhost\r\n{headers}");
            let response = request(port, &head).await.expect("response");
            String::from_utf8_lossy(&response).into_owned()
        };
        let index = ask("GET /", "").await;
        assert!(index.starts_with("HTTP/1.1 200"), "{index}");
        assert!(index.ends_with("<!doctype html>"), "{index}");
        assert!(index.contains("content-security-policy: default-src 'none'"));

        assert!(index.contains("camera=(self), microphone=(self), display-capture=(self)"));
        assert!(index.contains("worker-src 'self'"));
        assert!(!index.contains("script-src 'unsafe-inline'"));
        for path in ["/plugin.html", "/pl%75gin.html"] {
            let frame = ask(&format!("GET {path}"), "").await;
            assert!(frame.ends_with("plugin"));
            assert!(frame.contains("sandbox allow-scripts; default-src 'none'"));
            assert!(frame.contains("camera=(), microphone=(), display-capture=()"));
            assert!(!frame.contains("allow-same-origin"));
        }

        let brotli = ask("GET /diddy.js", "Accept-Encoding: br\r\n").await;
        assert!(brotli.contains("content-encoding: br\r\n"), "{brotli}");
        assert!(brotli.contains("content-type: text/javascript"), "{brotli}");
        assert!(brotli.contains("vary: Accept-Encoding\r\n"), "{brotli}");
        let etag = brotli
            .lines()
            .find_map(|line| line.strip_prefix("etag: "))
            .expect("etag");
        let again = ask(
            "GET /diddy.js",
            &format!("Accept-Encoding: br\r\nIf-None-Match: {etag}\r\n"),
        )
        .await;
        assert!(again.starts_with("HTTP/1.1 304"), "{again}");
        assert!(again.ends_with("\r\n\r\n"), "{again}");
        // The tag of one encoding says nothing about another.
        let plain = ask("GET /diddy.js", &format!("If-None-Match: {etag}\r\n")).await;
        assert!(plain.starts_with("HTTP/1.1 200"), "{plain}");
        assert!(!plain.contains("content-encoding"), "{plain}");
        // In chunks, as the server does not know the length.
        assert!(plain.contains(&script), "{plain}");
        assert!(plain.ends_with("\r\n0\r\n\r\n"), "{plain}");

        let compressed = fs::metadata(directory.path().join("diddy.js.br")).expect("br");
        let head = ask("HEAD /diddy.js", "Accept-Encoding: br\r\n").await;
        assert!(head.contains(&format!("content-length: {}\r\n", compressed.len())));
        assert!(head.ends_with("\r\n\r\n"), "{head}");
        assert!(
            ask("GET /config.json", "")
                .await
                .ends_with(r#"{"homeserver":"example.org"}"#)
        );
        for path in ["/diddy.js.br", "/nothing", "/../index.html"] {
            let response = ask(&format!("GET {path}"), "").await;
            assert!(response.starts_with("HTTP/1.1 404"), "{path}: {response}");
        }
        let post = ask("POST /", "Content-Length: 0\r\n").await;
        assert!(post.starts_with("HTTP/1.1 405"), "{post}");
        assert!(post.contains("allow: GET, HEAD\r\n"), "{post}");
        assert!(health(port).await.expect("health"));
    }

    #[tokio::test]
    async fn a_request_is_answered_before_the_server_stops() {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.expect("bind");
        let address = listener.local_addr().expect("address");
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let service = Service::Push(Box::new(push::tests::gateway()));
        let mut serving = tokio::spawn(serve(listener, Arc::new(service), async {
            let _ = stopped.await;
        }));

        let mut stream = tokio::net::TcpStream::connect(address)
            .await
            .expect("connect");
        let head = "POST /_matrix/push/v1/notify HTTP/1.1\r\nHost: localhost\r\n\
                    Content-Length: 2\r\nExpect: 100-continue\r\n\r\n";
        stream.write_all(head.as_bytes()).await.expect("write");
        // Says that the gateway has begun with the request, and waits for its body.
        let mut begun = [0; 25];
        stream.read_exact(&mut begun).await.expect("read");
        assert_eq!(&begun, b"HTTP/1.1 100 Continue\r\n\r\n");

        stop.send(()).expect("still serving");
        let ended = tokio::time::timeout(Duration::from_millis(100), &mut serving).await;
        assert!(ended.is_err(), "it does not wait for the answer");
        stream.write_all(b"{}").await.expect("write");
        let mut answer = String::new();
        stream.read_to_string(&mut answer).await.expect("read");
        assert!(answer.starts_with("HTTP/1.1 400"), "{answer}");
        let ended = tokio::time::timeout(LAST_ANSWERS / 2, serving).await;
        ended.expect("it ends after the answer").expect("serve");
    }

    #[test]
    fn refuses_a_directory_without_a_client() {
        let directory = tempfile::tempdir().expect("directory");
        assert!(Site::load(directory.path(), None).is_err());
    }

    /// The image names its Rust itself (rust-toolchain.toml would make rustup fetch the
    /// components listed there), so the two could drift apart.
    #[test]
    fn the_image_builds_with_the_pinned_rust() {
        let channel = include_str!("../../../rust-toolchain.toml")
            .lines()
            .find_map(|line| line.strip_prefix("channel = "))
            .expect("channel")
            .trim_matches('"');
        let images: Vec<&str> = include_str!("../Dockerfile")
            .lines()
            .filter(|line| line.starts_with("FROM ") && line.contains(" rust:"))
            .collect();
        assert!(!images.is_empty());
        for image in images {
            assert!(image.contains(&format!(" rust:{channel}-")), "{image}");
        }
    }

    /// Cargo's lock lies in its home, next to the registry. Stages and images that share only the
    /// registry unpack the same crate at the same time, and one of them fails.
    #[test]
    fn the_images_share_cargos_lock_with_its_registry() {
        for dockerfile in [
            include_str!("../Dockerfile"),
            include_str!("../../diddy-web/Dockerfile"),
        ] {
            let stages: Vec<&str> = dockerfile
                .split("\nFROM ")
                .filter(|stage| stage.contains("--mount=type=cache,"))
                .collect();
            assert!(!stages.is_empty());
            for stage in stages {
                assert!(stage.contains("\nENV CARGO_HOME=/cargo\n"), "{stage}");
                for mount in stage
                    .split_whitespace()
                    .filter(|word| word.starts_with("--mount=type=cache,"))
                {
                    assert!(
                        mount.ends_with(",target=/cargo") || mount.ends_with(",target=/src/target"),
                        "{mount}"
                    );
                }
            }
        }
    }
}
