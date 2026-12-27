//! Serves Diddy's browser client: the files of `DIDDY_BROWSER_DIR` (default `/app`), held in
//! memory, and `/config.json` with the preset `DIDDY_HOMESERVER`.
//!
//! Listens on `PORT` (default 8080) on all interfaces; `/healthz` answers `ok`.
//! `diddy-browser-server --health` asks that of the server running on `PORT` and exits with 0 or
//! 1: the container health check, as the image has no shell or curl.
//! `diddy-browser-server --compress <dir>` writes the `.br` and `.gz` files the server sends to
//! browsers that accept them; the image build runs it.

mod files;
mod myinstants;
mod rules;
mod site;

use std::convert::Infallible;
use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context as _;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::{TokioIo, TokioTimer};
use tokio::net::TcpListener;
use tracing_subscriber::EnvFilter;

use crate::site::Site;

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
            let healthy = health(port()?).await.unwrap_or(false);
            std::process::exit(if healthy { 0 } else { 1 });
        }
        [flag, directory] if flag == "--compress" => {
            return files::compress(&PathBuf::from(directory));
        }
        _ => anyhow::bail!("usage: diddy-browser-server [--health | --compress <dir>]"),
    }

    let port = port()?;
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

    let listener = TcpListener::bind(("0.0.0.0", port))
        .await
        .with_context(|| format!("cannot listen on port {port}"))?;
    tracing::info!("diddy-browser-server listening on :{port}");
    serve(listener, Arc::new(site), shutdown()).await;
    tracing::info!("shutting down");
    Ok(())
}

fn port() -> anyhow::Result<u16> {
    match std::env::var("PORT") {
        Ok(port) => port.parse().context("PORT is not a port number"),
        Err(_) => Ok(8080),
    }
}

/// Answers connections until `shutdown` resolves.
async fn serve(listener: TcpListener, site: Arc<Site>, shutdown: impl Future<Output = ()>) {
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
            () = &mut shutdown => return,
        };
        let site = Arc::clone(&site);
        tokio::spawn(async move {
            let service = service_fn(move |request| {
                let site = Arc::clone(&site);
                async move {
                    let response = if request.uri().path().starts_with("/myinstants/") {
                        myinstants::respond(request).await
                    } else {
                        site.respond(&request)
                    };
                    Ok::<_, Infallible>(response)
                }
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

    /// A directory of its own, removed again when the test ends.
    struct Directory(PathBuf);

    impl Directory {
        fn new(name: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "diddy-browser-server-{name}-{}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).expect("directory");
            Self(path)
        }
    }

    impl Drop for Directory {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[tokio::test]
    async fn serves_a_directory_over_tcp() {
        let directory = Directory::new("serve");
        let script = "export const diddy = 1;\n".repeat(200);
        fs::write(directory.0.join("index.html"), "<!doctype html>").expect("write");
        fs::write(directory.0.join("diddy.js"), &script).expect("write");
        fs::write(directory.0.join("plugin.html"), "plugin").expect("write");
        files::compress(&directory.0).expect("compress");
        assert!(directory.0.join("diddy.js.br").is_file());
        assert!(directory.0.join("diddy.js.gz").is_file());
        // Too small to be worth it.
        assert!(!directory.0.join("index.html.br").exists());

        let site = Site::load(&directory.0, Some("example.org")).expect("site");
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.expect("bind");
        let port = listener.local_addr().expect("address").port();
        tokio::spawn(serve(listener, Arc::new(site), std::future::pending()));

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
        assert!(plain.ends_with(&script));

        let head = ask("HEAD /diddy.js", "").await;
        assert!(head.contains(&format!("content-length: {}\r\n", script.len())));
        assert!(head.ends_with("\r\n\r\n"), "{head}");
        assert!(
            ask("GET /config.json", "")
                .await
                .ends_with(r#"{"homeserver":"example.org"}"#)
        );
        for path in ["/diddy.js.br", "/diddy.js.gz", "/nothing", "/../index.html"] {
            let response = ask(&format!("GET {path}"), "").await;
            assert!(response.starts_with("HTTP/1.1 404"), "{path}: {response}");
        }
        let post = ask("POST /", "Content-Length: 0\r\n").await;
        assert!(post.starts_with("HTTP/1.1 405"), "{post}");
        assert!(post.contains("allow: GET, HEAD\r\n"), "{post}");
        assert!(health(port).await.expect("health"));
    }

    #[tokio::test]
    async fn an_update_reaches_people_although_browsers_keep_the_files() {
        use http_body_util::BodyExt as _;
        use hyper::{Request, header};

        let directory = Directory::new("version");
        fs::write(
            directory.0.join("index.html"),
            r#"<script src="start.js"></script>"#,
        )
        .expect("write");
        fs::write(directory.0.join("start.js"), "1").expect("write");
        // Status, `Cache-Control` and body.
        let ask = async |site: &Site, path: &str| {
            let request = Request::get(path).body(()).expect("request");
            let response = site.respond(&request);
            let status = response.status().as_u16();
            let caching = response.headers()[header::CACHE_CONTROL]
                .to_str()
                .expect("text")
                .to_owned();
            let body = response.into_body().collect().await.expect("body");
            let body = String::from_utf8(body.to_bytes().to_vec()).expect("text");
            (status, caching, body)
        };
        let script = |page: &str| {
            let name = page.split('"').nth(1).expect("script");
            assert!(name.starts_with("v/"), "{page}");
            format!("/{name}")
        };
        let forever = "public, max-age=31536000, immutable".to_owned();

        let old = Site::load(&directory.0, None).expect("site");
        let (status, caching, page) = ask(&old, "/").await;
        assert_eq!((status, caching.as_str()), (200, "no-cache"));
        let old_script = script(&page);
        assert_eq!(
            ask(&old, &old_script).await,
            (200, forever.clone(), "1".into())
        );
        // By its own name a file is asked for every time.
        assert_eq!(
            ask(&old, "/start.js").await,
            (200, "no-cache".into(), "1".into())
        );
        assert_eq!(ask(&old, "/v/0/gone.js").await.0, 404);

        fs::write(directory.0.join("start.js"), "2").expect("write");
        let new = Site::load(&directory.0, None).expect("site");
        let new_script = script(&ask(&new, "/").await.2);
        assert_ne!(old_script, new_script);
        assert_eq!(ask(&new, &new_script).await, (200, forever, "2".into()));
        // A tab from before the update still gets files, but does not keep them.
        assert_eq!(
            ask(&new, &old_script).await,
            (200, "no-cache".into(), "2".into())
        );
    }

    #[test]
    fn refuses_a_directory_without_a_client() {
        let directory = Directory::new("empty");
        assert!(Site::load(&directory.0, None).is_err());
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
}
