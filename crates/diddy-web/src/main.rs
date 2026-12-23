//! The website at <https://diddy.zip>: landing page and downloads, rendered on the server.
//!
//! One binary with every file compiled in. Listens on `PORT` (default 8080) on all interfaces;
//! `/healthz` answers `ok`. `diddy-web --health` asks that of the server running on `PORT` and
//! exits with 0 or 1: the container health check, as the image has no shell or curl.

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
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::{TokioIo, TokioTimer};
use tokio::net::TcpListener;
use tracing_subscriber::EnvFilter;

use crate::release::Releases;
use crate::site::Site;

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

    let shutdown = shutdown();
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
        let site = Arc::clone(&site);
        tokio::spawn(async move {
            let service = service_fn(move |request| {
                let site = Arc::clone(&site);
                async move { Ok::<_, Infallible>(site.respond(request).await) }
            });
            let connection = http1::Builder::new()
                .timer(TokioTimer::new())
                .header_read_timeout(Duration::from_secs(10))
                .serve_connection(TokioIo::new(stream), service);
            if let Err(error) = connection.await {
                tracing::debug!("connection ended: {error}");
            }
        });
    }
    tracing::info!("shutting down");
    Ok(())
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
