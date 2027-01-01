//! Everything the server answers, read into memory at startup. Requests are looked up in a map
//! by URL path, so they never touch the file system.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use bytes::Bytes;
use http_body_util::{Either, Full};
use hyper::header::{self, HeaderName, HeaderValue};
use hyper::{HeaderMap, Method, Request, Response, StatusCode};
use tokio::sync::Semaphore;

use crate::body::{Body, Unpacked};
use crate::files;
use crate::rules::{self, Encoding};

/// How many files are unpacked at once. Each takes up to 6 MB for as long as its client reads, so
/// without a limit a few hundred slow ones would use up the memory.
const UNPACKING: usize = 16;

struct File {
    content_type: &'static str,
    /// Compressed when there is a `brotli_etag`.
    bytes: Bytes,
    etag: HeaderValue,
    brotli_etag: Option<HeaderValue>,
}

impl File {
    fn new(url: &str, bytes: Vec<u8>, brotli: bool) -> anyhow::Result<Self> {
        Ok(Self {
            content_type: rules::content_type(url),
            etag: rules::etag(&bytes, false).try_into()?,
            brotli_etag: brotli
                .then(|| rules::etag(&bytes, true).try_into())
                .transpose()?,
            bytes: bytes.into(),
        })
    }
}

pub struct Site {
    files: HashMap<String, File>,
    unpacking: Arc<Semaphore>,
}

impl Site {
    /// Reads `root`; `homeserver` goes into `/config.json`.
    pub fn load(root: &Path, homeserver: Option<&str>) -> anyhow::Result<Self> {
        let mut files = HashMap::new();
        for found in files::list(root)? {
            let file = File::new(&found.url, files::read(&found.path)?, found.brotli)?;
            files.insert(found.url, file);
        }
        // A wrong or empty directory would otherwise look like a healthy server.
        anyhow::ensure!(
            files.contains_key("/index.html"),
            "no index.html in {}",
            root.display()
        );
        let config = serde_json::json!({ "homeserver": homeserver }).to_string();
        let url = "/config.json";
        files.insert(url.to_owned(), File::new(url, config.into_bytes(), false)?);
        Ok(Self {
            files,
            unpacking: Arc::new(Semaphore::new(UNPACKING)),
        })
    }

    pub fn respond(&self, request: &Request<impl Sized>) -> Response<Body> {
        let head = request.method() == Method::HEAD;
        let key = rules::lookup_key(request.uri().path());
        let mut response = if request.method() != Method::GET && !head {
            let mut response = plain(StatusCode::METHOD_NOT_ALLOWED, "Method Not Allowed\n");
            response
                .headers_mut()
                .insert(header::ALLOW, HeaderValue::from_static("GET, HEAD"));
            response
        } else if request.uri().path() == "/healthz" {
            if rules::pick_encoding(preferences(request.headers()), false).is_some() {
                plain(StatusCode::OK, "ok\n")
            } else {
                not_acceptable()
            }
        } else {
            match key.as_ref().and_then(|key| self.files.get(key)) {
                Some(file) => serve(file, request.headers(), head, &self.unpacking),
                None => plain(StatusCode::NOT_FOUND, "Not Found\n"),
            }
        };
        let policy = match key.as_deref() {
            Some("/plugin.html") => rules::PLUGIN_HEADERS,
            Some("/watch.html") => rules::PLAYER_HEADERS,
            _ => rules::SECURITY_HEADERS,
        };
        for (name, value) in policy {
            response.headers_mut().insert(
                HeaderName::from_static(name),
                HeaderValue::from_static(value),
            );
        }
        if head {
            // Keeps Content-Length: hyper sends no body for HEAD but would count the empty one.
            *response.body_mut() = Either::Left(Full::default());
        }
        response
    }
}

fn plain(status: StatusCode, text: &'static str) -> Response<Body> {
    let mut response = Response::new(Either::Left(Full::from(text)));
    *response.status_mut() = status;
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    headers.insert(header::CONTENT_LENGTH, HeaderValue::from(text.len()));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

/// The fields of `Accept-Encoding`, of which there can be several.
fn preferences(request: &HeaderMap) -> impl Iterator<Item = &str> {
    request
        .get_all(header::ACCEPT_ENCODING)
        .into_iter()
        .filter_map(|value| value.to_str().ok())
}

fn not_acceptable() -> Response<Body> {
    let mut response = plain(StatusCode::NOT_ACCEPTABLE, "");
    response
        .headers_mut()
        .insert(header::VARY, HeaderValue::from_static("Accept-Encoding"));
    response
}

fn serve(
    file: &File,
    request: &HeaderMap,
    head: bool,
    unpacking: &Arc<Semaphore>,
) -> Response<Body> {
    let encoding = rules::pick_encoding(preferences(request), file.brotli_etag.is_some());
    let Some(encoding) = encoding else {
        return not_acceptable();
    };
    let brotli_etag = file
        .brotli_etag
        .as_ref()
        .filter(|_| encoding == Encoding::Brotli);
    let etag = brotli_etag.unwrap_or(&file.etag);
    let unchanged = etag.to_str().is_ok_and(|etag| {
        request
            .get_all(header::IF_NONE_MATCH)
            .into_iter()
            .filter_map(|value| value.to_str().ok())
            .any(|tags| rules::etag_matches(tags, etag))
    });
    let mut response = Response::new(Either::Left(Full::default()));
    let headers = response.headers_mut();
    headers.insert(header::ETAG, etag.clone());
    // The names carry no hash: asking every time is what lets an update of the container reach
    // people at once.
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    headers.insert(header::VARY, HeaderValue::from_static("Accept-Encoding"));
    if unchanged {
        *response.status_mut() = StatusCode::NOT_MODIFIED;
        return response;
    }
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static(file.content_type),
    );
    if brotli_etag.is_some() {
        headers.insert(header::CONTENT_ENCODING, HeaderValue::from_static("br"));
    } else if file.brotli_etag.is_some() {
        if head {
            return response;
        }
        // Without a length: it is known only at the end.
        let Ok(slot) = Arc::clone(unpacking).try_acquire_owned() else {
            return plain(
                StatusCode::SERVICE_UNAVAILABLE,
                "Try again, or accept Brotli\n",
            );
        };
        *response.body_mut() = Either::Right(Unpacked::new(file.bytes.clone(), slot));
        return response;
    }
    headers.insert(header::CONTENT_LENGTH, HeaderValue::from(file.bytes.len()));
    *response.body_mut() = Either::Left(Full::new(file.bytes.clone()));
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    use hyper::body::Body as _;

    #[test]
    fn split_accept_encoding_preserves_order_and_specificity() {
        let file = File::new("/index.html", vec![], true).unwrap();
        let unpacking = Arc::new(Semaphore::new(1));
        let encoded = |fields: &[&str]| {
            let mut headers = HeaderMap::new();
            for field in fields {
                headers.append(header::ACCEPT_ENCODING, field.parse().unwrap());
            }
            let response = serve(&file, &headers, false, &unpacking);
            assert_eq!(response.status(), StatusCode::OK);
            response.headers().contains_key(header::CONTENT_ENCODING)
        };
        for (first, second, expected) in [
            ("gzip", "br", true),
            ("*", "br;q=0", false),
            ("br;q=0", "*", false),
            ("*;q=0", "br;q=0.5", true),
            ("gzip, br", "br;q=0", false),
            ("br;q=0", "br", true),
        ] {
            let combined = format!("{first}, {second}");
            assert_eq!(encoded(&[&combined]), expected, "{combined}");
            assert_eq!(encoded(&[first, second]), expected, "{combined}");
        }
    }

    #[tokio::test]
    async fn get_and_head_reject_unacceptable_bodies() {
        use http_body_util::BodyExt as _;

        let directory = tempfile::tempdir().unwrap();
        std::fs::write(directory.path().join("index.html"), "x".repeat(4096)).unwrap();
        std::fs::write(directory.path().join("plain.png"), "png").unwrap();
        files::compress(directory.path()).unwrap();
        let site = Site::load(directory.path(), None).unwrap();

        let neither = "identity;q=0, br;q=0";
        let no_identity = "identity;q=0, br";
        for (path, accept, status) in [
            ("/", neither, StatusCode::NOT_ACCEPTABLE),
            ("/", no_identity, StatusCode::OK),
            ("/plain.png", neither, StatusCode::NOT_ACCEPTABLE),
            ("/plain.png", no_identity, StatusCode::NOT_ACCEPTABLE),
            ("/config.json", no_identity, StatusCode::NOT_ACCEPTABLE),
            ("/healthz", no_identity, StatusCode::NOT_ACCEPTABLE),
            ("/healthz", "br", StatusCode::OK),
        ] {
            for method in [Method::GET, Method::HEAD] {
                let request = Request::builder()
                    .method(method.clone())
                    .uri(path)
                    .header(header::ACCEPT_ENCODING, accept)
                    // A tag that matches must not turn a refusal into a 304.
                    .header(header::IF_NONE_MATCH, "*")
                    .body(())
                    .unwrap();
                let response = site.respond(&request);
                let what = format!("{method} {path} {accept}");
                if status == StatusCode::OK {
                    assert_ne!(response.status(), StatusCode::NOT_ACCEPTABLE, "{what}");
                    continue;
                }
                assert_eq!(response.status(), status, "{what}");
                let headers = response.headers();
                assert_eq!(headers[header::CONTENT_LENGTH], "0", "{what}");
                assert_eq!(headers[header::VARY], "Accept-Encoding", "{what}");
                assert!(!headers.contains_key(header::CONTENT_ENCODING), "{what}");
                let body = response.into_body().collect().await.unwrap();
                assert!(body.to_bytes().is_empty(), "{what}");
            }
        }
    }

    #[test]
    fn a_preferred_identity_unpacks_the_copy() {
        let file = File::new("/index.html", vec![], true).unwrap();
        let mut headers = HeaderMap::new();
        headers.append(header::ACCEPT_ENCODING, "br;q=0.2".parse().unwrap());
        headers.append(header::ACCEPT_ENCODING, "identity".parse().unwrap());
        let response = serve(&file, &headers, false, &Arc::new(Semaphore::new(1)));
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()[header::ETAG], file.etag);
        assert!(!response.headers().contains_key(header::CONTENT_ENCODING));
        assert!(matches!(response.body(), Either::Right(_)));
    }

    #[test]
    fn if_none_match_can_match_in_the_second_field() {
        let file = File::new("/index.html", vec![], false).unwrap();
        let mut headers = HeaderMap::new();
        headers.append(header::IF_NONE_MATCH, HeaderValue::from_static("\"old\""));
        headers.append(header::IF_NONE_MATCH, file.etag.clone());
        let response = serve(&file, &headers, false, &Arc::new(Semaphore::new(1)));
        assert_eq!(response.status(), StatusCode::NOT_MODIFIED);
    }

    #[test]
    fn slow_clients_without_brotli_do_not_use_up_the_memory() {
        let directory = tempfile::tempdir().unwrap();
        std::fs::write(directory.path().join("index.html"), "x".repeat(4096)).unwrap();
        files::compress(directory.path()).unwrap();
        let site = Site::load(directory.path(), None).unwrap();
        let ask = |accept: &str| {
            let request = Request::get("/").header(header::ACCEPT_ENCODING, accept);
            site.respond(&request.body(()).unwrap())
        };

        let mut reading: Vec<_> = (0..UNPACKING).map(|_| ask("gzip")).collect();
        assert!(reading.iter().all(|one| one.status() == StatusCode::OK));
        assert_eq!(ask("gzip").status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(ask("br").status(), StatusCode::OK);

        let request = Request::head("/")
            .header(header::ACCEPT_ENCODING, "gzip")
            .body(())
            .unwrap();
        let head = site.respond(&request);
        assert_eq!(head.status(), StatusCode::OK);
        assert_eq!(
            head.headers()[header::ETAG],
            reading[0].headers()[header::ETAG]
        );
        assert!(head.body().is_end_stream());

        reading.pop();
        assert_eq!(ask("gzip").status(), StatusCode::OK);
    }
}
