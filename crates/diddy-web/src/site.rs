//! Everything the server answers, held in memory. Files are compiled into the binary and looked
//! up by exact path, so requests never touch the file system.

use std::collections::HashMap;
use std::io::Write as _;
use std::sync::{Arc, Mutex, PoisonError};

use bytes::Bytes;
use http_body_util::Full;
use hyper::header::{self, HeaderValue};
use hyper::{Method, Request, Response, StatusCode};

use crate::pages::{self, Assets};
use crate::release::{Release, Releases};
use crate::rules::{self, Encoding};

/// One response body in every encoding worth having.
pub struct Entry {
    content_type: &'static str,
    cache_control: &'static str,
    identity: Bytes,
    brotli: Option<Bytes>,
    gzip: Option<Bytes>,
}

impl Entry {
    fn new(path: &str, content_type: &'static str, body: Vec<u8>) -> Self {
        let (brotli, gzip) = if rules::compressible(content_type) {
            (
                smaller(brotli(&body), body.len()),
                smaller(gzip(&body), body.len()),
            )
        } else {
            (None, None)
        };
        Self {
            content_type,
            cache_control: rules::cache_control(path),
            identity: body.into(),
            brotli,
            gzip,
        }
    }

    fn available(&self) -> Vec<Encoding> {
        let mut available = Vec::with_capacity(2);
        if self.brotli.is_some() {
            available.push(Encoding::Brotli);
        }
        if self.gzip.is_some() {
            available.push(Encoding::Gzip);
        }
        available
    }

    fn body(&self, encoding: Encoding) -> &Bytes {
        match encoding {
            Encoding::Brotli => self.brotli.as_ref(),
            Encoding::Gzip => self.gzip.as_ref(),
            Encoding::Identity => None,
        }
        .unwrap_or(&self.identity)
    }
}

fn smaller(compressed: Vec<u8>, original: usize) -> Option<Bytes> {
    (compressed.len() < original).then(|| compressed.into())
}

fn brotli(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let params = brotli::enc::BrotliEncoderParams {
        quality: 11,
        ..Default::default()
    };
    // Reading from a slice and writing to a Vec cannot fail.
    let _ = brotli::BrotliCompress(&mut &data[..], &mut out, &params);
    out
}

fn gzip(data: &[u8]) -> Vec<u8> {
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
    // Writing to a Vec cannot fail.
    let _ = encoder.write_all(data);
    encoder.finish().unwrap_or_default()
}

/// Files served under their own name, which other sites and old links may use.
const PUBLIC: &[(&str, &[u8])] = &[
    ("/favicon.svg", include_bytes!("../assets/favicon.svg")),
    ("/licenses.txt", include_bytes!("../assets/licenses.txt")),
    ("/og.png", include_bytes!("../assets/og.png")),
    (
        "/og-rooftop.png",
        include_bytes!("../assets/og-rooftop.png"),
    ),
];

const STYLE: &str = include_str!("style.css");
const ROOFTOP: &[u8] = include_bytes!("../assets/rooftop.webp");
const MANROPE_LATIN: &[u8] = include_bytes!("../assets/fonts/manrope-latin-wght-normal.woff2");
const MANROPE_LATIN_EXT: &[u8] =
    include_bytes!("../assets/fonts/manrope-latin-ext-wght-normal.woff2");

/// The download page and the release it was rendered with.
type RenderedDownload = (Option<Arc<Release>>, Arc<Entry>);

pub struct Site {
    files: HashMap<String, Entry>,
    assets: Assets,
    home: Entry,
    releases: Arc<Releases>,
    download: Mutex<Option<RenderedDownload>>,
}

impl Site {
    pub fn new(releases: Arc<Releases>) -> Self {
        let mut files = HashMap::new();
        for (path, content) in PUBLIC {
            files.insert(
                (*path).to_owned(),
                Entry::new(path, rules::content_type(path), content.to_vec()),
            );
        }
        let mut hashed = |name: &str, content: &[u8]| {
            let path = format!("/assets/{}", rules::hashed_name(name, content));
            files.insert(
                path.clone(),
                Entry::new(&path, rules::content_type(name), content.to_vec()),
            );
            path
        };
        let rooftop = hashed("rooftop.webp", ROOFTOP);
        let style = STYLE
            .replace(
                "{manrope-latin}",
                &hashed("manrope-latin.woff2", MANROPE_LATIN),
            )
            .replace(
                "{manrope-latin-ext}",
                &hashed("manrope-latin-ext.woff2", MANROPE_LATIN_EXT),
            )
            .replace("{rooftop}", &rooftop);
        let style = hashed("style.css", style.as_bytes());

        let assets = Assets { style, rooftop };
        let home = Entry::new(
            "/",
            "text/html; charset=utf-8",
            pages::home(&assets).into_bytes(),
        );
        Self {
            files,
            assets,
            home,
            releases,
            download: Mutex::default(),
        }
    }

    pub async fn respond(&self, request: Request<impl Sized>) -> Response<Full<Bytes>> {
        let head = request.method() == Method::HEAD;
        if request.method() != Method::GET && !head {
            let mut response = plain(StatusCode::METHOD_NOT_ALLOWED, "Method Not Allowed\n");
            response
                .headers_mut()
                .insert(header::ALLOW, HeaderValue::from_static("GET, HEAD"));
            return response;
        }
        let accept = request
            .headers()
            .get(header::ACCEPT_ENCODING)
            .and_then(|value| value.to_str().ok());
        let path = request.uri().path();
        let mut response = match path {
            "/healthz" => plain(StatusCode::OK, "ok\n"),
            "/api/release" => {
                let release = self.releases.get().await;
                let json = release.map_or(serde_json::Value::Null, |release| release.to_json());
                let mut response = Response::new(Full::new(Bytes::from(json.to_string())));
                set(&mut response, header::CONTENT_TYPE, "application/json");
                set(&mut response, header::CACHE_CONTROL, "no-store");
                response
            }
            _ => match rules::normalise_path(path).as_deref() {
                Some("/") => serve(&self.home, accept, StatusCode::OK),
                Some("/download") => serve(&*self.download_page().await, accept, StatusCode::OK),
                Some(key) => match self.files.get(key) {
                    Some(entry) => serve(entry, accept, StatusCode::OK),
                    None => serve(&self.home, accept, StatusCode::NOT_FOUND),
                },
                None => serve(&self.home, accept, StatusCode::NOT_FOUND),
            },
        };
        for (name, value) in rules::SECURITY_HEADERS {
            set(&mut response, *name, value);
        }
        if head {
            // Keeps Content-Length: hyper sends no body for HEAD but would count the empty one.
            *response.body_mut() = Full::default();
        }
        response
    }

    /// Renders the download page again only when the release changed.
    async fn download_page(&self) -> Arc<Entry> {
        let release = self.releases.get().await;
        let mut cached = self.download.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((rendered_for, entry)) = cached.as_ref()
            && *rendered_for == release
        {
            return Arc::clone(entry);
        }
        let html = pages::download(&self.assets, release.as_deref());
        let entry = Arc::new(Entry::new(
            "/download",
            "text/html; charset=utf-8",
            html.into_bytes(),
        ));
        *cached = Some((release, Arc::clone(&entry)));
        entry
    }
}

fn set<K: header::IntoHeaderName>(
    response: &mut Response<Full<Bytes>>,
    name: K,
    value: &'static str,
) {
    response
        .headers_mut()
        .insert(name, HeaderValue::from_static(value));
}

fn plain(status: StatusCode, text: &'static str) -> Response<Full<Bytes>> {
    let mut response = Response::new(Full::new(Bytes::from_static(text.as_bytes())));
    *response.status_mut() = status;
    set(
        &mut response,
        header::CONTENT_TYPE,
        "text/plain; charset=utf-8",
    );
    set(&mut response, header::CACHE_CONTROL, "no-store");
    response
}

fn serve(entry: &Entry, accept: Option<&str>, status: StatusCode) -> Response<Full<Bytes>> {
    let encoding = rules::pick_encoding(accept, &entry.available());
    let body = entry.body(encoding).clone();
    let length = body.len();
    let mut response = Response::new(Full::new(body));
    *response.status_mut() = status;
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static(entry.content_type),
    );
    headers.insert(header::CONTENT_LENGTH, HeaderValue::from(length));
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static(if status == StatusCode::OK {
            entry.cache_control
        } else {
            "no-store"
        }),
    );
    headers.insert(header::VARY, HeaderValue::from_static("Accept-Encoding"));
    if let Some(value) = encoding.header() {
        headers.insert(header::CONTENT_ENCODING, HeaderValue::from_static(value));
    }
    response
}
