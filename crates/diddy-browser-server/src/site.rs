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
    /// Of all files together. Below `/v/<version>/` a file never changes, so browsers need not
    /// ask for it again; an update brings another version. Only the page itself, which names the
    /// version, is asked for every time.
    version: String,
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
        // The headers count as well: browsers keep them with the file.
        let policies = [
            rules::SECURITY_HEADERS,
            rules::PLUGIN_HEADERS,
            rules::PLAYER_HEADERS,
        ];
        let version = rules::version(
            files
                .iter()
                .map(|(url, file)| (url.as_str(), &file.identity.bytes[..]))
                .chain(
                    policies
                        .into_iter()
                        .flatten()
                        .map(|(name, value)| (*name, value.as_bytes())),
                ),
        );
        let is_file = |name: &str| files.contains_key(&format!("/{name}"));
        let page = match files.get("/index.html") {
            Some(page) => std::str::from_utf8(&page.identity.bytes)
                .context("index.html is not UTF-8")
                .map(|page| rules::with_version(page, &version, is_file))?,
            // A wrong or empty directory would otherwise look like a healthy server.
            None => anyhow::bail!("no index.html in {}", root.display()),
        };
        files.insert(
            "/index.html".to_owned(),
            File {
                content_type: rules::content_type("index.html"),
                identity: Body::new(page.into_bytes(), Encoding::Identity)?,
                // Those on disk name no version. It is small enough to go out as it is.
                brotli: None,
                gzip: None,
            },
        );
        Ok(Self { files, version })
    }

    pub fn respond(&self, request: &Request<impl Sized>) -> Response<Full<Bytes>> {
        let head = request.method() == Method::HEAD;
        let path = rules::lookup_key(request.uri().path());
        let (version, key) = path.as_deref().map(rules::split_version).unzip();
        // A page opened before an update asks below the old version: it gets the file of today,
        // which must not be kept under that name.
        let caching = if version.flatten() == Some(self.version.as_str()) {
            "public, max-age=31536000, immutable"
        } else {
            "no-cache"
        };
        let mut response = if request.method() != Method::GET && !head {
            let mut response = plain(StatusCode::METHOD_NOT_ALLOWED, "Method Not Allowed\n");
            response
                .headers_mut()
                .insert(header::ALLOW, HeaderValue::from_static("GET, HEAD"));
            response
        } else if request.uri().path() == "/healthz" {
            plain(StatusCode::OK, "ok\n")
        } else {
            match key.and_then(|key| self.files.get(key)) {
                Some(file) => serve(file, request.headers(), caching),
                None => plain(StatusCode::NOT_FOUND, "Not Found\n"),
            }
        };
        let policy = match key {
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

fn serve(file: &File, request: &HeaderMap, caching: &'static str) -> Response<Full<Bytes>> {
    let value = |name| request.get(name).and_then(|value| value.to_str().ok());
    let encoding = rules::pick_encoding(value(header::ACCEPT_ENCODING), &file.available());
    let body = file.body(encoding);
    let unchanged = body.etag.to_str().is_ok_and(|etag| {
        value(header::IF_NONE_MATCH).is_some_and(|tags| rules::etag_matches(tags, etag))
    });
    let mut response = Response::new(Full::default());
    let headers = response.headers_mut();
    headers.insert(header::ETAG, body.etag.clone());
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static(caching));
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
