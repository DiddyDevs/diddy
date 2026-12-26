#![cfg_attr(target_family = "wasm", allow(dead_code, unused_imports))]
//! HTTPS requests of plugins: a GET of an address on one of the hosts the plugin's manifest
//! lists, without cookies, redirects or a way into the local network, with a time and size
//! limit. The answer goes back to the plugin as it is.

use std::sync::OnceLock;
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use reqwest::Url;

#[cfg(not(target_family = "wasm"))]
use crate::link_preview::PublicDnsResolver;

const TIMEOUT: Duration = Duration::from_secs(10);
/// The largest body a plugin gets (SponsorBlock answers a hash prefix with many videos).
pub const MAX_BODY_BYTES: usize = 4 * 1024 * 1024;

/// Status and body (as text, invalid UTF-8 replaced).
#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize)]
pub struct HttpAnswer {
    pub status: u16,
    pub body: String,
}

/// Whether `url` may be fetched for a plugin with `hosts`: HTTPS, the default port, no user
/// info, a listed host.
pub fn allowed(url: &Url, hosts: &[String]) -> bool {
    url.scheme() == "https"
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && url
            .host_str()
            .is_some_and(|host| hosts.iter().any(|allowed| allowed == host))
}

#[cfg(not(target_family = "wasm"))]
fn client() -> Result<&'static reqwest::Client> {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    if let Some(client) = CLIENT.get() {
        return Ok(client);
    }
    let client = reqwest::Client::builder()
        .user_agent("Diddy/1.0 (plugin)")
        .timeout(TIMEOUT)
        // A listed name that resolves into the local network is refused, as for link previews.
        .dns_resolver(PublicDnsResolver)
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    Ok(CLIENT.get_or_init(|| client))
}

#[cfg(not(target_family = "wasm"))]
pub async fn get(url: &str, hosts: &[String]) -> Result<HttpAnswer> {
    let url = Url::parse(url).context("not an address")?;
    if !allowed(&url, hosts) {
        bail!("the plugin may not fetch from this address");
    }
    let mut response = client()?.get(url).send().await?;
    let status = response.status().as_u16();
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        body.extend_from_slice(&chunk);
        if body.len() > MAX_BODY_BYTES {
            bail!("the answer is larger than {MAX_BODY_BYTES} bytes");
        }
    }
    Ok(HttpAnswer {
        status,
        body: String::from_utf8_lossy(&body).into_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_https_on_a_listed_host_is_allowed() {
        let hosts = vec!["sponsor.ajay.app".to_owned()];
        let ok = |url: &str| allowed(&Url::parse(url).unwrap(), &hosts);
        assert!(ok("https://sponsor.ajay.app/api/skipSegments/abcd?x=1"));
        assert!(!ok("http://sponsor.ajay.app/"));
        assert!(!ok("https://sponsor.ajay.app:8443/"));
        assert!(!ok("https://user:pw@sponsor.ajay.app/"));
        assert!(!ok("https://evil.example/"));
        assert!(!ok("https://sponsor.ajay.app.evil.example/"));
    }
}

#[cfg(target_family = "wasm")]
pub async fn get(url: &str, hosts: &[String]) -> Result<HttpAnswer> {
    use wasm_bindgen::prelude::*;
    #[wasm_bindgen]
    extern "C" {
        #[wasm_bindgen(catch,js_name=diddyPluginGet)]
        async fn fetch(url: &str, max: usize) -> Result<JsValue, JsValue>;
    }
    let url = Url::parse(url)?;
    if !allowed(&url, hosts) {
        bail!("the plugin may not fetch from this address");
    }
    let data = fetch(url.as_str(), MAX_BODY_BYTES)
        .await
        .ok()
        .and_then(|v| v.as_string())
        .context("Plugin request failed")?;
    Ok(serde_json::from_str(&data)?)
}
