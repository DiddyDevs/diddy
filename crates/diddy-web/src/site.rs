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
    (
        "/og-balloon.png",
        include_bytes!("../assets/og-balloon.png"),
    ),
];

const STYLE: &str = include_str!("style.css");

macro_rules! asset {
    ($name:literal, $file:literal) => {
        ($name, include_bytes!(concat!("../assets/", $file)))
    };
}

/// Files served under `/assets/` with their hash in the name. The pages ask for them by the
/// name here, the styles as `{name}`.
const HASHED: &[(&str, &[u8])] = &[
    asset!("figtree.woff2", "fonts/figtree-latin.woff2"),
    asset!("bagel-fat-one.woff2", "fonts/bagel-fat-one-latin.woff2"),
    asset!("call-1100.webp", "img/call-1100.webp"),
    asset!("call-2000.webp", "img/call-2000.webp"),
    asset!("poker-1400.webp", "img/poker-1400.webp"),
    asset!("crew.webp", "img/crew.webp"),
    asset!("balloon-diddy.webp", "img/balloon-diddy.webp"),
    asset!("app-diddy-1280.webp", "img/app-diddy-1280.webp"),
    asset!("app-diddy-2400.webp", "img/app-diddy-2400.webp"),
    asset!("balloon-butter.webp", "img/balloon-butter.webp"),
    asset!("app-butter-1280.webp", "img/app-butter-1280.webp"),
    asset!("app-butter-2400.webp", "img/app-butter-2400.webp"),
    asset!("balloon-easter.webp", "img/balloon-easter.webp"),
    asset!("app-easter-1280.webp", "img/app-easter-1280.webp"),
    asset!("app-easter-2400.webp", "img/app-easter-2400.webp"),
    asset!("balloon-newyear.webp", "img/balloon-newyear.webp"),
    asset!("app-newyear-1280.webp", "img/app-newyear-1280.webp"),
    asset!("app-newyear-2400.webp", "img/app-newyear-2400.webp"),
    asset!("balloon-green.webp", "img/balloon-green.webp"),
    asset!("app-green-1280.webp", "img/app-green-1280.webp"),
    asset!("app-green-2400.webp", "img/app-green-2400.webp"),
    asset!("face-juno.webp", "img/face-juno.webp"),
    asset!("face-mochi.webp", "img/face-mochi.webp"),
    asset!("face-luna.webp", "img/face-luna.webp"),
    asset!("face-pixel.webp", "img/face-pixel.webp"),
    asset!("face-otis.webp", "img/face-otis.webp"),
    asset!("face-wren.webp", "img/face-wren.webp"),
    asset!("face-kiki.webp", "img/face-kiki.webp"),
    asset!("face-ferris.webp", "img/face-ferris.webp"),
];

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
        let mut assets = Assets::default();
        let mut style = STYLE.to_owned();
        let mut hash = |name: &'static str, content: &[u8]| {
            let path = format!("/assets/{}", rules::hashed_name(name, content));
            files.insert(
                path.clone(),
                Entry::new(&path, rules::content_type(name), content.to_vec()),
            );
            assets.insert(name, path.clone());
            path
        };
        for (name, content) in HASHED {
            let path = hash(name, content);
            style = style.replace(&format!("{{{name}}}"), &path);
        }
        hash("style.css", style.as_bytes());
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Every `/assets/` link of the pages and the styles leads to a file.
    #[test]
    fn asset_links_lead_somewhere() {
        let site = Site::new(Arc::new(Releases::new().expect("client")));
        let style = site.assets.url("style.css");
        let text = |body: &Bytes| String::from_utf8(body.to_vec()).expect("text");
        let download = pages::download(&site.assets, None);
        for page in [
            text(&site.home.identity),
            text(&site.files[style].identity),
            download,
        ] {
            let links: Vec<&str> = page
                .split("/assets/")
                .skip(1)
                .map(|rest| rest.split(['"', ')', ' ']).next().unwrap_or_default())
                .collect();
            assert!(!links.is_empty());
            for link in links {
                assert!(
                    site.files.contains_key(&format!("/assets/{link}")),
                    "{link}"
                );
            }
        }
    }
}
