//! How much media we download, and how. Every response is read chunk by
//! chunk and dropped once it passes its cap, so neither a server that
//! announces a huge file nor one that never stops sending can fill the
//! memory or the disk. The announced size (`Content-Length`, an event's
//! `info.size`) is only a hint: what counts is what arrives.
//!
//! The SDK reads a media response into one buffer, whatever its size, so
//! the client gets [`CappedMediaFetcher`] instead of its default fetcher.
//! It asks the same endpoints and fills the SDK's media store as before.

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context as _, Result, anyhow, bail};
use matrix_sdk::config::RequestConfig;
use matrix_sdk::media::{
    MediaFetcher, MediaFormat, MediaRequestParameters, MediaThumbnailSettings,
};
use matrix_sdk::ruma::api::Metadata as _;
use matrix_sdk::ruma::api::client::authenticated_media;
use matrix_sdk::ruma::events::room::MediaSource;
use matrix_sdk::{BoxFuture, Client, SharedObservable, TransmissionProgress};
use reqwest::{StatusCode, Url};
use sha2::{Digest as _, Sha256};
use tokio::sync::Semaphore;

use crate::media_stream::Cipher;

/// Thumbnails: the server scales them, so anything bigger is not one.
pub const MAX_THUMBNAIL_BYTES: u64 = 16 * 1024 * 1024;
/// Whole files held in memory: pictures, emotes, stickers, PDFs, texts.
pub const MAX_IN_MEMORY_BYTES: u64 = 256 * 1024 * 1024;
/// Files streamed to disk: videos, audio and saved files.
pub const MAX_STREAM_BYTES: u64 = 4 * 1024 * 1024 * 1024;
/// Whole files downloaded into memory at once. Thumbnails do not wait. In an
/// encrypted room every picture is a whole file.
const PARALLEL_FILES: usize = 16;
/// Of those, how many may be big ([`is_big`]).
const PARALLEL_BIG_FILES: usize = 4;
/// Files up to this size are small: with all of [`PARALLEL_FILES`] on their
/// way they take less memory than one of the biggest file.
const SMALL_FILE_BYTES: u64 = 8 * 1024 * 1024;
/// Files from this size on are checked and decrypted on a thread for blocking
/// work: for a big one that takes longer than anything else may wait.
pub(crate) const DECRYPT_ELSEWHERE_BYTES: usize = 512 * 1024;
/// A download that gets no bytes for this long has failed.
pub(crate) const STALL: Duration = Duration::from_secs(60);
/// The longest a single download may take; the stall timeout ends dead ones.
pub(crate) const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(24 * 60 * 60);

static PARALLEL: Semaphore = Semaphore::const_new(PARALLEL_FILES);
static PARALLEL_BIG: Semaphore = Semaphore::const_new(PARALLEL_BIG_FILES);

/// Whether a file of the announced size waits for one of the few slots for big
/// ones. A size that was not announced may be anything.
fn is_big(announced: Option<u64>) -> bool {
    announced.is_none_or(|bytes| bytes > SMALL_FILE_BYTES)
}

/// Why a download was stopped for its size.
pub fn too_large(cap: u64) -> String {
    format!(
        "the file is larger than {} MB, the most Diddy downloads",
        cap / (1024 * 1024)
    )
}

/// Whether a download may go on with `received` bytes so far and the size
/// the server announced, under `cap`.
pub fn within_cap(received: u64, announced: Option<u64>, cap: u64) -> bool {
    received <= cap && announced.is_none_or(|announced| announced <= cap)
}

/// Reads the body of `response` into `sink`, chunk by chunk, and stops with
/// an error once more than `cap` bytes were announced or have arrived, or
/// when no byte arrives for [`STALL`]. Returns the number of bytes read.
pub async fn read_capped(
    response: reqwest::Response,
    cap: u64,
    mut sink: impl FnMut(&[u8]) -> Result<()>,
) -> Result<u64> {
    let announced = response.content_length();
    if !within_cap(0, announced, cap) {
        bail!(too_large(cap));
    }
    let mut received = 0u64;
    use futures_util::TryStreamExt as _;
    let mut stream = response.bytes_stream();
    loop {
        let chunk = crate::tasks::time::timeout(STALL, stream.try_next())
            .await
            .map_err(|_| anyhow!("the download stalled"))??;
        let Some(chunk) = chunk else {
            return Ok(received);
        };
        received = received.saturating_add(chunk.len() as u64);
        if !within_cap(received, None, cap) {
            bail!(too_large(cap));
        }
        sink(&chunk)?;
    }
}

/// The URL of `uri` on `homeserver`: the file, or a thumbnail of it.
pub(crate) fn media_url(
    homeserver: &Url,
    uri: &str,
    authenticated: bool,
    thumbnail: Option<&MediaThumbnailSettings>,
) -> Result<Url> {
    let mxc = crate::media::validate_mxc(uri)?;
    let (server, id) = mxc.parts().context("not a valid mxc URI")?;
    let endpoint = if thumbnail.is_some() {
        "thumbnail"
    } else {
        "download"
    };
    let mut url = homeserver.clone();
    {
        let mut segments = url
            .path_segments_mut()
            .map_err(|()| anyhow!("the homeserver URL cannot have a path"))?;
        segments.pop_if_empty();
        if authenticated {
            segments.extend(["_matrix", "client", "v1", "media", endpoint]);
        } else {
            segments.extend(["_matrix", "media", "v3", endpoint]);
        }
        segments.extend([server.as_str(), id]);
    }
    if let Some(settings) = thumbnail {
        url.query_pairs_mut()
            .append_pair("width", &settings.width.to_string())
            .append_pair("height", &settings.height.to_string())
            .append_pair("method", settings.method.as_str())
            .append_pair("animated", if settings.animated { "true" } else { "false" });
    }
    Ok(url)
}

/// Sends a GET for media, with the access token on the authenticated
/// endpoints. An expired token is refreshed once, as the SDK would do for
/// its own requests. Any other answer than success is an error.
pub(crate) async fn get_media(
    client: &Client,
    url: Url,
    authenticated: bool,
) -> Result<reqwest::Response> {
    let send = || {
        let mut request = client
            .http_client()
            .raw()
            .get(url.clone())
            .timeout(DOWNLOAD_TIMEOUT);
        if authenticated && let Some(token) = client.access_token() {
            request = request.bearer_auth(token);
        }
        request.send()
    };
    let mut response = send().await?;
    if response.status() == StatusCode::UNAUTHORIZED
        && authenticated
        && client.refresh_access_token().await.is_ok()
    {
        response = send().await?;
    }
    if !response.status().is_success() {
        bail!("the media server answered {}", response.status());
    }
    Ok(response)
}

/// Whether the homeserver has the authenticated media endpoints.
pub(crate) async fn uses_authenticated_media(client: &Client) -> Result<bool> {
    let versions = client
        .supported_versions()
        .await
        .map_err(crate::tasks::error)?;
    Ok(authenticated_media::get_content::v1::Request::PATH_BUILDER.is_supported(&versions))
}

/// Downloads `request` into memory within its cap, and decrypts it.
async fn fetch(client: &Client, request: &MediaRequestParameters) -> Result<Vec<u8>> {
    let (uri, thumbnail, encrypted) = match &request.source {
        MediaSource::Plain(uri) => {
            let thumbnail = match &request.format {
                MediaFormat::Thumbnail(settings) => Some(settings),
                MediaFormat::File => None,
            };
            (uri.to_string(), thumbnail, None)
        }
        // Encrypted media has no server thumbnails.
        MediaSource::Encrypted(file) => (file.url.to_string(), None, Some(Cipher::of(file)?)),
    };
    let cap = if thumbnail.is_some() {
        MAX_THUMBNAIL_BYTES
    } else {
        MAX_IN_MEMORY_BYTES
    };
    let authenticated = uses_authenticated_media(client).await?;
    let url = media_url(&client.homeserver(), &uri, authenticated, thumbnail)?;
    // Held until the bytes are read.
    let mut permit = match thumbnail {
        Some(_) => None,
        None => Some(PARALLEL.acquire().await?),
    };
    let mut response = get_media(client, url.clone(), authenticated).await?;
    if permit.is_some() && is_big(response.content_length()) {
        // Up to 256 MB each: only a few of them at once, and those that wait
        // leave their place to the small ones.
        drop(permit.take());
        permit = match PARALLEL_BIG.try_acquire() {
            Ok(big) => Some(big),
            Err(_) => {
                // The server would not wait for us that long: ask again.
                drop(response);
                let big = PARALLEL_BIG.acquire().await?;
                response = get_media(client, url, authenticated).await?;
                Some(big)
            }
        };
    }
    let mut bytes = Vec::new();
    read_capped(response, cap, |chunk| {
        bytes.extend_from_slice(chunk);
        Ok(())
    })
    .await?;
    let Some((cipher, hash)) = encrypted else {
        return Ok(bytes);
    };
    let bytes_len = bytes.len();
    let decrypt = move || {
        if Sha256::digest(&bytes).as_slice() != hash.as_slice() {
            bail!("the file was changed on the server (its hash does not match)");
        }
        cipher.apply(0, &mut bytes);
        Ok(bytes)
    };
    let decrypted = if bytes_len >= DECRYPT_ELSEWHERE_BYTES {
        crate::tasks::task::spawn_blocking(decrypt)
            .await
            .map_err(crate::tasks::error)?
    } else {
        decrypt()
    };
    drop(permit);
    decrypted
}

/// The SDK's media fetcher with the caps of this module. Progress is not
/// reported; Diddy does not ask the SDK for it.
#[derive(Debug, Default)]
pub struct CappedMediaFetcher;

impl CappedMediaFetcher {
    pub fn shared() -> Arc<dyn MediaFetcher> {
        Arc::new(Self)
    }
}

impl MediaFetcher for CappedMediaFetcher {
    fn fetch_media_content<'a>(
        &'a self,
        client: &'a Client,
        request: &'a MediaRequestParameters,
        _: Option<SharedObservable<TransmissionProgress>>,
    ) -> BoxFuture<'a, Result<Vec<u8>, matrix_sdk::Error>> {
        Box::pin(async move {
            fetch(client, request)
                .await
                .map_err(|err| matrix_sdk::Error::UnknownError(err.into()))
        })
    }

    fn fetch_media_content_with_config<'a>(
        &'a self,
        client: &'a Client,
        request: &'a MediaRequestParameters,
        _: RequestConfig,
        progress: Option<SharedObservable<TransmissionProgress>>,
    ) -> BoxFuture<'a, Result<Vec<u8>, matrix_sdk::Error>> {
        self.fetch_media_content(client, request, progress)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use matrix_sdk::ruma::api::client::media::get_content_thumbnail::v3::Method;
    use matrix_sdk::ruma::uint;

    #[test]
    fn downloads_stop_at_the_cap_whatever_was_announced() {
        assert!(within_cap(0, None, 10));
        assert!(within_cap(10, Some(10), 10));
        assert!(!within_cap(11, None, 10));
        // A server that announces too much is not read at all.
        assert!(!within_cap(0, Some(11), 10));
        // One that announces little but sends more is stopped by what arrives.
        assert!(!within_cap(11, Some(5), 10));
    }

    #[test]
    fn only_files_that_may_be_big_wait_for_a_big_slot() {
        assert!(!is_big(Some(0)));
        assert!(!is_big(Some(SMALL_FILE_BYTES)));
        assert!(is_big(Some(SMALL_FILE_BYTES + 1)));
        assert!(is_big(None));
        // The small ones together stay below the cap of a single file.
        assert!(PARALLEL_FILES as u64 * SMALL_FILE_BYTES <= MAX_IN_MEMORY_BYTES);
    }

    #[test]
    fn media_urls_use_the_authenticated_endpoints_when_there_are_some() {
        let homeserver = Url::parse("https://matrix.example.org/").unwrap();
        let file = |authenticated| {
            media_url(&homeserver, "mxc://example.org/abc123", authenticated, None)
                .unwrap()
                .to_string()
        };
        assert_eq!(
            file(true),
            "https://matrix.example.org/_matrix/client/v1/media/download/example.org/abc123"
        );
        assert_eq!(
            file(false),
            "https://matrix.example.org/_matrix/media/v3/download/example.org/abc123"
        );
        let below = Url::parse("https://example.org/matrix").unwrap();
        assert_eq!(
            media_url(&below, "mxc://example.org/abc", true, None)
                .unwrap()
                .as_str(),
            "https://example.org/matrix/_matrix/client/v1/media/download/example.org/abc"
        );
        assert!(media_url(&homeserver, "https://example.org/abc", true, None).is_err());
    }

    #[test]
    fn thumbnail_urls_carry_the_size_and_method() {
        let homeserver = Url::parse("https://matrix.example.org").unwrap();
        let mut settings = MediaThumbnailSettings::with_method(Method::Scale, uint!(96), uint!(64));
        settings.animated = true;
        assert_eq!(
            media_url(&homeserver, "mxc://example.org/abc", true, Some(&settings))
                .unwrap()
                .as_str(),
            "https://matrix.example.org/_matrix/client/v1/media/thumbnail/example.org/abc\
             ?width=96&height=64&method=scale&animated=true"
        );
    }

    #[test]
    fn the_size_error_names_the_cap() {
        assert_eq!(
            too_large(MAX_IN_MEMORY_BYTES),
            "the file is larger than 256 MB, the most Diddy downloads"
        );
    }
}
