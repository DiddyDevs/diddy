//! Everything the server answers, read into memory at startup. Requests are looked up in a map
//! by URL path, so they never touch the file system.

use std::collections::HashMap;
use std::fs;
use std::path::Path;

use anyhow::Context as _;
use bytes::Bytes;
use http_body_util::Full;
use hyper::header::{self, HeaderName, HeaderValue};
use hyper::{HeaderMap, Method, Request, Response, StatusCode};

use crate::files;
use crate::rules::{self, Encoding};

/// One body in one encoding.
struct Body {
    bytes: Bytes,
    etag: HeaderValue,
}

impl Body {
    fn new(bytes: Vec<u8>, encoding: Encoding) -> anyhow::Result<Self> {
        Ok(Self {
            etag: rules::etag(&bytes, encoding).try_into()?,
            bytes: bytes.into(),
        })
    }
}

struct File {
    content_type: &'static str,
    identity: Body,
    brotli: Option<Body>,
    gzip: Option<Body>,
}

impl File {
    fn available(&self) -> Vec<Encoding> {
        let brotli = self.brotli.as_ref().map(|_| Encoding::Brotli);
        let gzip = self.gzip.as_ref().map(|_| Encoding::Gzip);
        brotli.into_iter().chain(gzip).collect()
    }

    fn body(&self, encoding: Encoding) -> &Body {
        match encoding {
            Encoding::Brotli => self.brotli.as_ref(),
            Encoding::Gzip => self.gzip.as_ref(),
            Encoding::Identity => None,
        }
        .unwrap_or(&self.identity)
    }
}

pub struct Site {
    files: HashMap<String, File>,
}

impl Site {
    /// Reads `root`; `homeserver` goes into `/config.json`.
    pub fn load(root: &Path, homeserver: Option<&str>) -> anyhow::Result<Self> {
        let mut files = HashMap::new();
        for (url, path) in files::list(root)? {
            let read = |encoding| -> anyhow::Result<Option<Body>> {
                let Some(path) = files::variant(&path, encoding).filter(|path| path.is_file())
                else {
                    return Ok(None);
                };
                let bytes =
                    fs::read(&path).with_context(|| format!("cannot read {}", path.display()))?;
                Ok(Some(Body::new(bytes, encoding)?))
            };
            let bytes =
                fs::read(&path).with_context(|| format!("cannot read {}", path.display()))?;
            let file = File {
                content_type: rules::content_type(&url),
                identity: Body::new(bytes, Encoding::Identity)?,
                brotli: read(Encoding::Brotli)?,
                gzip: read(Encoding::Gzip)?,
            };
            files.insert(url, file);
        }
        // A wrong or empty directory would otherwise look like a healthy server.
        anyhow::ensure!(
            files.contains_key("/index.html"),
            "no index.html in {}",
            root.display()
        );
        let config = serde_json::json!({ "homeserver": homeserver }).to_string();
        files.insert(
            "/config.json".to_owned(),
            File {
                content_type: rules::content_type("config.json"),
                identity: Body::new(config.into_bytes(), Encoding::Identity)?,
                brotli: None,
                gzip: None,
            },
        );
        Ok(Self { files })
    }

    pub fn respond(&self, request: &Request<impl Sized>) -> Response<Full<Bytes>> {
        let head = request.method() == Method::HEAD;
        let key = rules::lookup_key(request.uri().path());
        let mut response = if request.method() != Method::GET && !head {
            let mut response = plain(StatusCode::METHOD_NOT_ALLOWED, "Method Not Allowed\n");
            response
                .headers_mut()
                .insert(header::ALLOW, HeaderValue::from_static("GET, HEAD"));
            response
        } else if request.uri().path() == "/healthz" {
            plain(StatusCode::OK, "ok\n")
        } else {
            match key.as_ref().and_then(|key| self.files.get(key)) {
                Some(file) => serve(file, request.headers()),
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
            *response.body_mut() = Full::default();
        }
        response
    }
}

fn plain(status: StatusCode, text: &'static str) -> Response<Full<Bytes>> {
    let mut response = Response::new(Full::new(Bytes::from_static(text.as_bytes())));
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

fn serve(file: &File, request: &HeaderMap) -> Response<Full<Bytes>> {
    let value = |name| request.get(name).and_then(|value| value.to_str().ok());
    let encoding = rules::pick_encoding(value(header::ACCEPT_ENCODING), &file.available());
    let body = file.body(encoding);
    let unchanged = body.etag.to_str().is_ok_and(|etag| {
        value(header::IF_NONE_MATCH).is_some_and(|tags| rules::etag_matches(tags, etag))
    });
    let mut response = Response::new(Full::default());
    let headers = response.headers_mut();
    headers.insert(header::ETAG, body.etag.clone());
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
    headers.insert(header::CONTENT_LENGTH, HeaderValue::from(body.bytes.len()));
    if let Some(value) = encoding.header() {
        headers.insert(header::CONTENT_ENCODING, HeaderValue::from_static(value));
    }
    *response.body_mut() = Full::new(body.bytes.clone());
    response
}
