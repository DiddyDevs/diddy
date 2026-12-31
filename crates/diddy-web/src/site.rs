//! Everything the server answers, held in memory. Files are compiled into the binary and looked
//! up by exact path, so requests never touch the file system.

use std::borrow::Cow;
use std::collections::HashMap;
use std::io::Write as _;
use std::sync::{Arc, Mutex, PoisonError};

use bytes::Bytes;
use http_body_util::Full;
use hyper::header::{self, HeaderValue};
use hyper::{Method, Request, Response, StatusCode};

use crate::pages::{self, Assets, View};
use crate::release::{Release, Releases};
use crate::rules::{self, Encoding};

/// One response body in every encoding worth having.
pub struct Entry {
    content_type: &'static str,
    cache_control: &'static str,
    identity: Bytes,
    brotli: Option<Bytes>,
    gzip: Option<Bytes>,
    /// Set for a page.
    view: Option<View>,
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
            view: None,
        }
    }

    fn page(view: View, html: String) -> Self {
        Self {
            view: Some(view),
            ..Self::new("/", "text/html; charset=utf-8", html.into_bytes())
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
        // The tests only need a smaller body, and the highest quality takes seconds.
        quality: if cfg!(test) { 4 } else { 11 },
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
    ("/og-yours.png", include_bytes!("../assets/og-yours.png")),
    ("/og.png", include_bytes!("../assets/og.png")),
    (
        "/og-rooftop.png",
        include_bytes!("../assets/og-rooftop.png"),
    ),
    (
        "/og-balloon-en.png",
        include_bytes!("../assets/og-balloon-en.png"),
    ),
    (
        "/og-balloon-de.png",
        include_bytes!("../assets/og-balloon-de.png"),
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
    asset!("balloon-diddy.webp", "img/balloon-diddy.webp"),
    asset!("app-en-diddy-1280.webp", "img/app-en-diddy-1280.webp"),
    asset!("app-en-diddy-2400.webp", "img/app-en-diddy-2400.webp"),
    asset!("app-de-diddy-1280.webp", "img/app-de-diddy-1280.webp"),
    asset!("app-de-diddy-2400.webp", "img/app-de-diddy-2400.webp"),
    asset!("balloon-daaark.webp", "img/balloon-daaark.webp"),
    asset!("app-en-daaark-1280.webp", "img/app-en-daaark-1280.webp"),
    asset!("app-en-daaark-2400.webp", "img/app-en-daaark-2400.webp"),
    asset!("app-de-daaark-1280.webp", "img/app-de-daaark-1280.webp"),
    asset!("app-de-daaark-2400.webp", "img/app-de-daaark-2400.webp"),
    asset!("balloon-butter.webp", "img/balloon-butter.webp"),
    asset!("app-en-butter-1280.webp", "img/app-en-butter-1280.webp"),
    asset!("app-en-butter-2400.webp", "img/app-en-butter-2400.webp"),
    asset!("app-de-butter-1280.webp", "img/app-de-butter-1280.webp"),
    asset!("app-de-butter-2400.webp", "img/app-de-butter-2400.webp"),
    asset!("balloon-easter.webp", "img/balloon-easter.webp"),
    asset!("app-en-easter-1280.webp", "img/app-en-easter-1280.webp"),
    asset!("app-en-easter-2400.webp", "img/app-en-easter-2400.webp"),
    asset!("app-de-easter-1280.webp", "img/app-de-easter-1280.webp"),
    asset!("app-de-easter-2400.webp", "img/app-de-easter-2400.webp"),
    asset!("balloon-newyear.webp", "img/balloon-newyear.webp"),
    asset!("app-en-newyear-1280.webp", "img/app-en-newyear-1280.webp"),
    asset!("app-en-newyear-2400.webp", "img/app-en-newyear-2400.webp"),
    asset!("app-de-newyear-1280.webp", "img/app-de-newyear-1280.webp"),
    asset!("app-de-newyear-2400.webp", "img/app-de-newyear-2400.webp"),
    asset!("balloon-green.webp", "img/balloon-green.webp"),
    asset!("app-en-green-1280.webp", "img/app-en-green-1280.webp"),
    asset!("app-en-green-2400.webp", "img/app-en-green-2400.webp"),
    asset!("app-de-green-1280.webp", "img/app-de-green-1280.webp"),
    asset!("app-de-green-2400.webp", "img/app-de-green-2400.webp"),
    asset!("call-en-1100.webp", "img/call-en-1100.webp"),
    asset!("call-en-2000.webp", "img/call-en-2000.webp"),
    asset!("poker-en.webp", "img/poker-en.webp"),
    asset!("call-de-1100.webp", "img/call-de-1100.webp"),
    asset!("call-de-2000.webp", "img/call-de-2000.webp"),
    asset!("poker-de.webp", "img/poker-de.webp"),
    (
        "crew.webp",
        include_bytes!("../../../assets/brand/crew.webp"),
    ),
    asset!("face-juno.webp", "img/face-juno.webp"),
    asset!("face-mochi.webp", "img/face-mochi.webp"),
    asset!("face-luna.webp", "img/face-luna.webp"),
    asset!("face-pixel.webp", "img/face-pixel.webp"),
    asset!("face-otis.webp", "img/face-otis.webp"),
    asset!("face-wren.webp", "img/face-wren.webp"),
    asset!("face-kiki.webp", "img/face-kiki.webp"),
    asset!("face-ferris.webp", "img/face-ferris.webp"),
];

/// The download page in every view and the release it was rendered with.
type RenderedDownload = (Option<Arc<Release>>, [Arc<Entry>; 4]);

pub struct Site {
    files: HashMap<String, Entry>,
    assets: Assets,
    /// In the order of [`View::ALL`], like the download page.
    home: [Entry; 4],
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
        let home = View::ALL.map(|view| Entry::page(view, pages::home(&assets, view)));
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
        let preferences = |name| {
            let fields = request.headers().get_all(name);
            let mut values = fields.iter().filter_map(|value| value.to_str().ok());
            let mut list = Cow::Borrowed(values.next()?);
            for value in values {
                list.to_mut().push(',');
                list.to_mut().push_str(value);
            }
            Some(list)
        };
        let encodings = preferences(header::ACCEPT_ENCODING);
        let accept = encodings.as_deref();
        let path = request.uri().path();
        let mut response = match path {
            "/healthz" | "/api/release" if rules::pick_encoding(accept, &[]).is_none() => {
                not_acceptable()
            }
            "/healthz" => plain(StatusCode::OK, "ok\n"),
            "/api/release" => {
                let release = self.releases.get().await;
                let json = release.map_or(serde_json::Value::Null, |release| release.to_json());
                let mut response = Response::new(Full::new(Bytes::from(json.to_string())));
                set(&mut response, header::CONTENT_TYPE, "application/json");
                set(&mut response, header::CACHE_CONTROL, "no-store");
                response
            }
            _ => {
                let path = rules::normalise_path(path);
                let (asked, route) =
                    rules::split_language(path.as_deref().unwrap_or("/not a path"));
                let view = View {
                    language: asked.unwrap_or_else(|| {
                        rules::pick_language(preferences(header::ACCEPT_LANGUAGE).as_deref())
                    }),
                    explicit: asked.is_some(),
                };
                let file = path.and_then(|path| self.files.get(&path));
                match (route.as_str(), file) {
                    ("/", _) => serve(&self.home[view.index()], accept, StatusCode::OK),
                    ("/download", _) => {
                        serve(&*self.download_page(view).await, accept, StatusCode::OK)
                    }
                    (_, Some(entry)) => serve(entry, accept, StatusCode::OK),
                    _ => serve(&self.home[view.index()], accept, StatusCode::NOT_FOUND),
                }
            }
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
    async fn download_page(&self, view: View) -> Arc<Entry> {
        let release = self.releases.get().await;
        let mut cached = self.download.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((rendered_for, entries)) = cached.as_ref()
            && *rendered_for == release
        {
            return Arc::clone(&entries[view.index()]);
        }
        let entries = View::ALL.map(|view| {
            let html = pages::download(&self.assets, view, release.as_deref());
            Arc::new(Entry::page(view, html))
        });
        let entry = Arc::clone(&entries[view.index()]);
        *cached = Some((release, entries));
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

fn not_acceptable() -> Response<Full<Bytes>> {
    let mut response = Response::new(Full::default());
    *response.status_mut() = StatusCode::NOT_ACCEPTABLE;
    set(&mut response, header::CACHE_CONTROL, "no-store");
    set(&mut response, header::VARY, "Accept-Encoding");
    set(&mut response, header::CONTENT_LENGTH, "0");
    response
}

fn serve(entry: &Entry, accept: Option<&str>, status: StatusCode) -> Response<Full<Bytes>> {
    let Some(encoding) = rules::pick_encoding(accept, &entry.available()) else {
        return not_acceptable();
    };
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
    let by_language = entry.view.is_some_and(|view| !view.explicit);
    headers.insert(
        header::VARY,
        HeaderValue::from_static(if by_language {
            "Accept-Encoding, Accept-Language"
        } else {
            "Accept-Encoding"
        }),
    );
    if let Some(view) = entry.view {
        headers.insert(
            header::CONTENT_LANGUAGE,
            HeaderValue::from_static(view.language.tag()),
        );
    }
    if let Some(value) = encoding.header() {
        headers.insert(header::CONTENT_ENCODING, HeaderValue::from_static(value));
    }
    response
}

#[cfg(test)]
mod tests {
    use std::sync::LazyLock;

    use super::*;

    /// Compresses every file, so it is built once for all tests.
    static SITE: LazyLock<Site> =
        LazyLock::new(|| Site::new(Arc::new(Releases::new().expect("client"))));

    /// Every `/assets/` link of the pages and the styles leads to a file.
    #[test]
    fn asset_links_lead_somewhere() {
        let site = &*SITE;
        let text = |body: &Bytes| String::from_utf8(body.to_vec()).expect("text");
        let mut documents = vec![text(&site.files[site.assets.url("style.css")].identity)];
        for view in View::ALL {
            documents.push(text(&site.home[view.index()].identity));
            documents.push(pages::download(&site.assets, view, None));
        }
        for document in documents {
            let links: Vec<&str> = document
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

    #[tokio::test]
    async fn get_and_head_reject_unacceptable_bodies() {
        use http_body_util::BodyExt as _;

        for path in ["/", "/healthz", "/api/release"] {
            for method in [Method::GET, Method::HEAD] {
                let request = Request::builder()
                    .method(method)
                    .uri(path)
                    .header(header::ACCEPT_ENCODING, "identity;q=0, br;q=0, gzip;q=0")
                    .body(())
                    .expect("request");
                let response = SITE.respond(request).await;
                assert_eq!(response.status(), StatusCode::NOT_ACCEPTABLE);
                assert_eq!(response.headers()[header::CONTENT_LENGTH], "0");
                assert_eq!(response.headers()[header::VARY], "Accept-Encoding");
                assert!(!response.headers().contains_key(header::CONTENT_ENCODING));
                assert!(
                    response
                        .into_body()
                        .collect()
                        .await
                        .expect("body")
                        .to_bytes()
                        .is_empty()
                );
            }
        }
    }

    #[tokio::test]
    async fn repeated_preferences_match_comma_separated_fields() {
        for (encodings, languages, encoding, language) in [
            (["*", "br;q=0"], ["en;q=0.5", "de"], "gzip", "de"),
            (["gzip, br;q=0", "br"], ["de", "en"], "br", "de"),
            (["br, gzip", "br;q=0"], ["en", "de"], "gzip", "en"),
        ] {
            let split = Request::get("/")
                .header(header::ACCEPT_ENCODING, encodings[0])
                .header(header::ACCEPT_ENCODING, encodings[1])
                .header(header::ACCEPT_LANGUAGE, languages[0])
                .header(header::ACCEPT_LANGUAGE, languages[1]);
            let combined = Request::get("/")
                .header(header::ACCEPT_ENCODING, encodings.join(", "))
                .header(header::ACCEPT_LANGUAGE, languages.join(", "));
            for request in [combined, split] {
                let response = SITE.respond(request.body(()).expect("request")).await;
                assert_eq!(response.headers()[header::CONTENT_ENCODING], encoding);
                assert_eq!(response.headers()[header::CONTENT_LANGUAGE], language);
            }
        }
    }

    #[tokio::test]
    async fn answers_in_the_language_of_the_visitor() {
        let site = &*SITE;
        for (path, accept, status, language, vary) in [
            ("/", "de-DE,en;q=0.5", 200, "de", true),
            ("/", "fr", 200, "en", true),
            ("/en", "de", 200, "en", false),
            ("/de/", "en", 200, "de", false),
            ("/nowhere", "de", 404, "de", true),
            ("/de/nowhere", "en", 404, "de", false),
            // A language goes before pages, not before files.
            ("/de/favicon.svg", "en", 404, "de", false),
        ] {
            let request = Request::builder()
                .uri(path)
                .header(header::ACCEPT_LANGUAGE, accept)
                .body(())
                .expect("request");
            let response = site.respond(request).await;
            let header = |name| response.headers()[name].to_str().expect("text");
            assert_eq!(response.status(), status, "{path}");
            assert_eq!(header(header::CONTENT_LANGUAGE), language, "{path}");
            let by_language = header(header::VARY).contains("Accept-Language");
            assert_eq!(by_language, vary, "{path}");
        }
    }
}
