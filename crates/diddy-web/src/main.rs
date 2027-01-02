//! The website at <https://diddy.zip>: landing page and downloads, rendered on the server.
//!
//! One binary with every file compiled in. Listens on `PORT` (default 8080) on all interfaces;
//! `/healthz` answers `ok`. `diddy-web --health` asks that of the server running on `PORT` and
//! exits with 0 or 1: the container health check, as the image has no shell or curl.

// A server has no proxy of a user's, and reqwest follows the environment by itself.
#![allow(clippy::disallowed_methods)]

mod icons;
mod pages;
mod release;
mod rules;
mod site;
mod texts;

use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context as _;
use bytes::Bytes;
use http_body_util::Full;
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Request, Response};
use hyper_util::rt::{TokioIo, TokioTimer};
use hyper_util::server::graceful::GracefulShutdown;
use tokio::net::TcpListener;
use tracing_subscriber::EnvFilter;

use crate::release::Releases;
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

    let port: u16 = match std::env::var("PORT") {
        Ok(port) => port.parse().context("PORT is not a port number")?,
        Err(_) => 8080,
    };
    if std::env::args().nth(1).as_deref() == Some("--health") {
        let healthy = health(port).await.unwrap_or(false);
        std::process::exit(if healthy { 0 } else { 1 });
    }
    let releases = Arc::new(Releases::new()?);
    let site = Arc::new(Site::new(Arc::clone(&releases)));
    // Ask GitHub now, so the first visitor of the download page does not wait for it.
    tokio::spawn(async move { releases.get().await });

    let listener = TcpListener::bind(("0.0.0.0", port))
        .await
        .with_context(|| format!("cannot listen on port {port}"))?;
    tracing::info!("diddy-web listening on :{port}");

    let respond = move |request: Request<Incoming>| {
        let site = Arc::clone(&site);
        async move { site.respond(request).await }
    };
    serve(listener, respond, shutdown()).await;
    Ok(())
}

/// Answers connections with `respond` until `shutdown` resolves, and then ends what it is
/// answering, unless that takes too long.
async fn serve<Answer>(
    listener: TcpListener,
    respond: impl Fn(Request<Incoming>) -> Answer + Clone + Send + 'static,
    shutdown: impl Future<Output = ()>,
) where
    Answer: Future<Output = Response<Full<Bytes>>> + Send + 'static,
{
    let connections = GracefulShutdown::new();
    tokio::pin!(shutdown);
    loop {
        let (stream, _) = tokio::select! {
            accepted = listener.accept() => match accepted {
                Ok(accepted) => accepted,
                Err(error) => {
                    tracing::warn!("cannot accept a connection: {error}");
                    continue;
                }
            },
            () = &mut shutdown => break,
        };
        let respond = respond.clone();
        let service = service_fn(move |request| {
            let answer = respond(request);
            async move { Ok::<_, Infallible>(answer.await) }
        });
        let connection = http1::Builder::new()
            .timer(TokioTimer::new())
            .header_read_timeout(Duration::from_secs(10))
            .serve_connection(TokioIo::new(stream), service);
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
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    let check = async {
        let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port)).await?;
        stream
            .write_all(b"GET /healthz HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
            .await?;
        let mut response = Vec::new();
        stream.read_to_end(&mut response).await?;
        anyhow::Ok(rules::is_ok_response(&response))
    };
    tokio::time::timeout(Duration::from_secs(5), check).await?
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
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    use tokio::sync::{Notify, oneshot};

    use super::*;

    #[tokio::test]
    async fn a_request_is_answered_before_the_server_stops() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.expect("bind");
        let address = listener.local_addr().expect("address");
        let (stop, stopped) = oneshot::channel::<()>();
        let (begun, finish) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
        let signals = (Arc::clone(&begun), Arc::clone(&finish));
        let respond = move |_: Request<Incoming>| {
            let (begun, finish) = signals.clone();
            async move {
                begun.notify_one();
                finish.notified().await;
                Response::new(Full::from("done"))
            }
        };
        let mut serving = tokio::spawn(serve(listener, respond, async {
            let _ = stopped.await;
        }));

        let mut stream = tokio::net::TcpStream::connect(address)
            .await
            .expect("connect");
        let head = b"GET / HTTP/1.1\r\nHost: localhost\r\n\r\n";
        stream.write_all(head).await.expect("write");
        begun.notified().await;

        stop.send(()).expect("still serving");
        let ended = tokio::time::timeout(Duration::from_millis(100), &mut serving).await;
        assert!(ended.is_err(), "it does not wait for the answer");
        finish.notify_one();
        let mut answer = String::new();
        stream.read_to_string(&mut answer).await.expect("read");
        assert!(answer.ends_with("\r\n\r\ndone"), "{answer}");
        let ended = tokio::time::timeout(LAST_ANSWERS / 2, serving).await;
        ended.expect("it ends after the answer").expect("serve");
    }
}
