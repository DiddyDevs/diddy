//! MyInstants does not expose its search pages via CORS. Relay only the
//! soundboard's three request shapes. Never serve upstream markup as HTML.
use std::sync::LazyLock;
use std::time::Duration;

use anyhow::Context as _;
use bytes::Bytes;
use http_body_util::Full;
use hyper::{Method, Request, Response, StatusCode, Uri};
use tokio::sync::Semaphore;

static SLOTS: Semaphore = Semaphore::const_new(6);
const ORIGIN: &str = "https://www.myinstants.com";

/// One for all requests: it keeps connections open, and making one reads the system's
/// certificates. Made for the first search, as most servers see none for a while.
static CLIENT: LazyLock<reqwest::Result<reqwest::Client>> = LazyLock::new(|| {
    reqwest::Client::builder()
        .user_agent("Diddy/1.0 (soundboard import)")
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(12))
        .build()
});

fn target(uri: &Uri) -> Option<(String, bool)> {
    let path = uri.path().strip_prefix("/myinstants/")?;
    if path.len() > 400 || path.contains("..") || path.contains(['\\', '%']) {
        return None;
    }
    if path == "en/search/" {
        let query = uri.query()?;
        if query.len() > 1024 {
            return None;
        }
        let url = reqwest::Url::parse(&format!("{ORIGIN}/{path}?{query}")).ok()?;
        let mut pairs = url.query_pairs();
        let (key, term) = pairs.next()?;
        let (next, page) = pairs.next()?;
        if key != "name"
            || term.is_empty()
            || next != "page"
            || page.parse::<u32>().is_err()
            || pairs.next().is_some()
        {
            return None;
        }
        return Some((url.to_string(), false));
    }
    if uri.query().is_some() {
        return None;
    }
    let audio = match path
        .trim_end_matches('/')
        .split('/')
        .collect::<Vec<_>>()
        .as_slice()
    {
        ["media", "sounds", file] if !file.is_empty() => true,
        [lang, "instant", slug] if lang.len() == 2 && !slug.is_empty() => false,
        _ => return None,
    };
    Some((format!("{ORIGIN}/{path}"), audio))
}

type Reply = Response<Full<Bytes>>;

pub async fn respond(request: Request<hyper::body::Incoming>) -> Reply {
    let empty = |status| {
        let mut response = Response::new(Full::default());
        *response.status_mut() = status;
        response
    };
    if request.method() != Method::GET
        || request
            .headers()
            .get("sec-fetch-site")
            .is_some_and(|s| s != "same-origin")
    {
        return empty(StatusCode::FORBIDDEN);
    }
    let Some((url, audio)) = target(request.uri()) else {
        return empty(StatusCode::BAD_REQUEST);
    };
    let Ok(_permit) = SLOTS.try_acquire() else {
        return empty(StatusCode::TOO_MANY_REQUESTS);
    };
    fetch(url, audio)
        .await
        .unwrap_or_else(|_| empty(StatusCode::BAD_GATEWAY))
}

async fn fetch(url: String, audio: bool) -> anyhow::Result<Reply> {
    let client = CLIENT.as_ref().context("cannot make an HTTPS client")?;
    let mut upstream = client.get(url).send().await?;
    let mut reply = Response::builder()
        .header("cache-control", "no-store")
        .header("content-security-policy", "sandbox; default-src 'none'")
        .header("cross-origin-resource-policy", "same-origin")
        .header("content-disposition", "attachment")
        .header("x-content-type-options", "nosniff");
    if upstream.status() == StatusCode::NOT_FOUND {
        return Ok(reply.status(StatusCode::NOT_FOUND).body(Full::default())?);
    }
    anyhow::ensure!(upstream.status().is_success(), "upstream failure");
    if audio {
        let kind = upstream
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default();
        anyhow::ensure!(kind.starts_with("audio/"), "expected audio");
        reply = reply.header("content-type", "audio/mpeg");
    } else {
        reply = reply.header("content-type", "application/octet-stream");
    }
    let limit = if audio { 8 } else { 3 } * 1024 * 1024;
    let mut body = Vec::new();
    while let Some(bytes) = upstream.chunk().await? {
        anyhow::ensure!(body.len() + bytes.len() <= limit, "too large");
        body.extend_from_slice(&bytes);
    }
    Ok(reply.body(Full::new(body.into()))?)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_soundboard_paths_reach_the_fixed_origin() {
        for (path, audio) in [
            ("en/search/?name=a%26b&page=3", false),
            ("en/instant/horn/", false),
            ("media/sounds/horn.mp3", true),
        ] {
            assert_eq!(
                target(&format!("/myinstants/{path}").parse().unwrap()),
                Some((format!("{ORIGIN}/{path}"), audio))
            );
        }
        for path in [
            "//evil.test",
            "login/",
            "media/sounds/../login",
            "en/instant/%2f..",
            "en/search/?name=x&page=3&redirect=y",
            "media/sounds/file?extra",
        ] {
            assert!(target(&format!("/myinstants/{path}").parse().unwrap()).is_none());
        }
    }
}
