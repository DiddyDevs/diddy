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
use bytes::Bytes;
use futures_util::TryStream;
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
use tokio::sync::{Semaphore, SemaphorePermit, watch};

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
const DECRYPT_ELSEWHERE_BYTES: usize = 512 * 1024;
/// How long waiting for response headers may take before an attempt fails.
/// Generous enough for slow federated homeservers fetching remote media, while
/// keeping dead sockets from hanging for up to [`DOWNLOAD_TIMEOUT`].
pub(crate) const HEADER_TIMEOUT: Duration = Duration::from_secs(30);
/// A download that gets no bytes for this long has failed.
pub(crate) const STALL: Duration = Duration::from_secs(60);
/// The longest a single download may take; the header and stall timeouts end
/// dead ones while slow-streaming files that keep delivering bytes finish.
pub(crate) const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(24 * 60 * 60);

static PARALLEL: Semaphore = Semaphore::const_new(PARALLEL_FILES);
static PARALLEL_BIG: Semaphore = Semaphore::const_new(PARALLEL_BIG_FILES);

/// Per-attempt network timeouts: waiting for response headers and waiting for
/// the next chunk of the response body.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Timeouts {
    pub(crate) header: Duration,
    pub(crate) stall: Duration,
}

impl Default for Timeouts {
    fn default() -> Self {
        Self {
            header: HEADER_TIMEOUT,
            stall: STALL,
        }
    }
}

/// Concurrency semaphores bounding in-memory downloads.
#[derive(Clone, Copy)]
struct Limits<'a> {
    parallel: &'a Semaphore,
    parallel_big: &'a Semaphore,
}

impl Limits<'static> {
    const GLOBAL: Self = Self {
        parallel: &PARALLEL,
        parallel_big: &PARALLEL_BIG,
    };
}

/// Why a single download attempt ended without completing.
#[derive(Debug)]
pub(crate) enum AttemptError {
    /// Sync came back online while this attempt was waiting on a socket from
    /// before the reconnect.
    Reconnected,
    /// Any other failure: timeout, HTTP status, transport error, size cap.
    Failed(anyhow::Error),
}

impl From<anyhow::Error> for AttemptError {
    fn from(err: anyhow::Error) -> Self {
        Self::Failed(err)
    }
}

/// Marks any prior reconnect signal as seen so only reconnects that happen
/// during the upcoming request abort it.
pub(crate) fn mark_unchanged(connected: &mut Option<watch::Receiver<()>>) {
    if let Some(rx) = connected.as_mut() {
        rx.mark_unchanged();
    }
}

/// Resolves once `connected` reports a reconnect. Without a receiver, or once
/// its sender has dropped, pends forever instead of aborting spuriously.
async fn reconnected(connected: &mut Option<watch::Receiver<()>>) {
    if let Some(rx) = connected.as_mut() {
        if rx.changed().await.is_ok() {
            return;
        }
        *connected = None;
    }
    std::future::pending::<()>().await
}

/// Returns `true` (and marks it seen) if a reconnect already happened since the
/// last [`mark_unchanged`], catching network/timeout errors that raced with a
/// simultaneous reconnect in a `biased` `select!`.
fn consume_reconnect(connected: &mut Option<watch::Receiver<()>>) -> bool {
    let Some(rx) = connected.as_mut() else {
        return false;
    };
    match rx.has_changed() {
        Ok(true) => {
            rx.mark_unchanged();
            true
        }
        Ok(false) => false,
        Err(_) => {
            *connected = None;
            false
        }
    }
}

fn network_error(err: anyhow::Error, connected: &mut Option<watch::Receiver<()>>) -> AttemptError {
    if consume_reconnect(connected) {
        AttemptError::Reconnected
    } else {
        AttemptError::Failed(err)
    }
}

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

/// Reads the next chunk from `stream`, stopping if no bytes arrive within
/// `stall` or if `connected` reports a reconnect.
pub(crate) async fn next_chunk<S>(
    stream: &mut S,
    stall: Duration,
    connected: &mut Option<watch::Receiver<()>>,
) -> std::result::Result<Option<Bytes>, AttemptError>
where
    S: TryStream<Ok = Bytes, Error = reqwest::Error> + Unpin,
{
    use futures_util::TryStreamExt as _;
    tokio::select! {
        biased;
        chunk = crate::tasks::time::timeout(stall, stream.try_next()) => match chunk {
            Ok(Ok(bytes)) => Ok(bytes),
            Ok(Err(err)) => Err(network_error(err.into(), connected)),
            Err(_) => Err(network_error(anyhow!("the download stalled"), connected)),
        },
        () = reconnected(connected) => Err(AttemptError::Reconnected),
    }
}

/// Reads the body of `response` into `sink`, chunk by chunk, and stops with
/// an error once more than `cap` bytes were announced or have arrived, when no
/// byte arrives for `stall`, or when `connected` reports a reconnect.
pub(crate) async fn read_capped_attempt(
    response: reqwest::Response,
    cap: u64,
    stall: Duration,
    connected: &mut Option<watch::Receiver<()>>,
    mut sink: impl FnMut(&[u8]) -> Result<()>,
) -> std::result::Result<u64, AttemptError> {
    let announced = response.content_length();
    if !within_cap(0, announced, cap) {
        return Err(AttemptError::Failed(anyhow!(too_large(cap))));
    }
    let mut received = 0u64;
    let mut stream = response.bytes_stream();
    loop {
        let Some(chunk) = next_chunk(&mut stream, stall, connected).await? else {
            return Ok(received);
        };
        received = received.saturating_add(chunk.len() as u64);
        if !within_cap(received, None, cap) {
            return Err(AttemptError::Failed(anyhow!(too_large(cap))));
        }
        sink(&chunk).map_err(AttemptError::Failed)?;
    }
}

/// Reads the body of `response` into `sink`, chunk by chunk, and stops with
/// an error once more than `cap` bytes were announced or have arrived, or
/// when no byte arrives for [`STALL`]. Returns the number of bytes read.
pub async fn read_capped(
    response: reqwest::Response,
    cap: u64,
    sink: impl FnMut(&[u8]) -> Result<()>,
) -> Result<u64> {
    match read_capped_attempt(response, cap, STALL, &mut None, sink).await {
        Ok(received) => Ok(received),
        Err(AttemptError::Failed(err)) => Err(err),
        Err(AttemptError::Reconnected) => bail!("the connection changed while downloading"),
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

async fn send_media_request(
    client: &Client,
    url: &Url,
    authenticated: bool,
    header_timeout: Duration,
    connected: &mut Option<watch::Receiver<()>>,
) -> std::result::Result<reqwest::Response, AttemptError> {
    let mut request = client
        .http_client()
        .raw()
        .get(url.clone())
        .timeout(DOWNLOAD_TIMEOUT);
    if authenticated && let Some(token) = client.access_token() {
        request = request.bearer_auth(token);
    }
    tokio::select! {
        biased;
        response = crate::tasks::time::timeout(header_timeout, request.send()) => match response {
            Ok(Ok(response)) => Ok(response),
            Ok(Err(err)) => Err(network_error(err.into(), connected)),
            Err(_) => Err(network_error(
                anyhow!("the media server did not answer in time"),
                connected,
            )),
        },
        () = reconnected(connected) => Err(AttemptError::Reconnected),
    }
}

/// Sends a GET for media, with the access token on the authenticated
/// endpoints. An expired token is refreshed once, as the SDK would do for
/// its own requests. Waiting for response headers is bounded by
/// `header_timeout` (independent of [`DOWNLOAD_TIMEOUT`], so slow streaming
/// bodies still finish) and cut short when `connected` reports a reconnect.
pub(crate) async fn get_media_attempt(
    client: &Client,
    url: &Url,
    authenticated: bool,
    header_timeout: Duration,
    connected: &mut Option<watch::Receiver<()>>,
) -> std::result::Result<reqwest::Response, AttemptError> {
    let mut response =
        send_media_request(client, url, authenticated, header_timeout, connected).await?;
    if response.status() == StatusCode::UNAUTHORIZED && authenticated {
        let refreshed = tokio::select! {
            biased;
            result = crate::tasks::time::timeout(header_timeout, client.refresh_access_token()) => {
                match result {
                    Ok(Ok(_)) => true,
                    Ok(Err(_)) | Err(_) if consume_reconnect(connected) => {
                        return Err(AttemptError::Reconnected);
                    }
                    Ok(Err(_)) | Err(_) => false,
                }
            }
            () = reconnected(connected) => return Err(AttemptError::Reconnected),
        };
        if refreshed {
            response =
                send_media_request(client, url, authenticated, header_timeout, connected).await?;
        }
    }
    if !response.status().is_success() {
        return Err(AttemptError::Failed(anyhow!(
            "the media server answered {}",
            response.status()
        )));
    }
    Ok(response)
}

/// Sends a GET for media with `header_timeout` and retries once if `connected`
/// reports a reconnect while waiting for response headers.
pub(crate) async fn get_media(
    client: &Client,
    url: &Url,
    authenticated: bool,
    header_timeout: Duration,
    connected: &mut Option<watch::Receiver<()>>,
) -> Result<reqwest::Response> {
    let mut retried = false;
    loop {
        mark_unchanged(connected);
        match get_media_attempt(client, url, authenticated, header_timeout, connected).await {
            Ok(response) => return Ok(response),
            Err(AttemptError::Reconnected) if !retried => {
                retried = true;
                tracing::debug!("retrying media request after reconnect");
                continue;
            }
            Err(AttemptError::Reconnected) => {
                bail!("the connection changed while downloading");
            }
            Err(AttemptError::Failed(err)) => return Err(err),
        }
    }
}

/// Whether the homeserver has the authenticated media endpoints.
pub(crate) async fn uses_authenticated_media(client: &Client) -> Result<bool> {
    let versions = client
        .supported_versions()
        .await
        .map_err(crate::tasks::error)?;
    Ok(authenticated_media::get_content::v1::Request::PATH_BUILDER.is_supported(&versions))
}

/// Keep Vec's geometric growth until doubling would overshoot the response.
/// A length header alone must never trigger a large allocation. If the body
/// outgrows its announcement, only the enforced cap guides further growth.
fn append_chunk(bytes: &mut Vec<u8>, chunk: &[u8], announced: Option<u64>, cap: u64) {
    let needed = bytes.len() + chunk.len();
    if needed > bytes.capacity() {
        // Both in-memory caps fit in usize, including on wasm32.
        let limit = announced
            .filter(|&size| size >= needed as u64)
            .unwrap_or(cap)
            .min(cap) as usize;
        if bytes.capacity() > limit / 2 {
            bytes.reserve_exact(limit - bytes.len());
        }
    }
    bytes.extend_from_slice(chunk);
}

/// One download attempt, acquiring and releasing the concurrency permit so a
/// reconnect or timeout never holds a slot across retries or leaks it.
#[expect(clippy::too_many_arguments)]
async fn download_once<'a>(
    client: &Client,
    url: &Url,
    authenticated: bool,
    is_thumbnail: bool,
    cap: u64,
    timeouts: Timeouts,
    limits: Limits<'a>,
    connected: &mut Option<watch::Receiver<()>>,
) -> std::result::Result<(Vec<u8>, Option<SemaphorePermit<'a>>), AttemptError> {
    // Held until the bytes are read (and decrypted by the caller).
    let mut permit = if is_thumbnail {
        None
    } else {
        Some(
            limits
                .parallel
                .acquire()
                .await
                .map_err(|err| AttemptError::Failed(err.into()))?,
        )
    };
    mark_unchanged(connected);
    let mut response =
        get_media_attempt(client, url, authenticated, timeouts.header, connected).await?;
    if permit.is_some() && is_big(response.content_length()) {
        // Up to 256 MB each: only a few of them at once, and those that wait
        // leave their place to the small ones.
        drop(permit.take());
        permit = match limits.parallel_big.try_acquire() {
            Ok(big) => Some(big),
            Err(_) => {
                // The server would not wait for us that long: ask again.
                drop(response);
                let big = limits
                    .parallel_big
                    .acquire()
                    .await
                    .map_err(|err| AttemptError::Failed(err.into()))?;
                mark_unchanged(connected);
                response =
                    get_media_attempt(client, url, authenticated, timeouts.header, connected)
                        .await?;
                Some(big)
            }
        };
    }
    let announced = response.content_length();
    let mut bytes = Vec::new();
    read_capped_attempt(response, cap, timeouts.stall, connected, |chunk| {
        append_chunk(&mut bytes, chunk, announced, cap);
        Ok(())
    })
    .await?;
    Ok((bytes, permit))
}

/// Downloads `request` into memory within its cap, and decrypts it.
async fn fetch(
    client: &Client,
    request: &MediaRequestParameters,
    connected: Option<watch::Receiver<()>>,
) -> Result<Vec<u8>> {
    fetch_with(
        client,
        request,
        Timeouts::default(),
        Limits::GLOBAL,
        connected,
    )
    .await
}

async fn fetch_with(
    client: &Client,
    request: &MediaRequestParameters,
    timeouts: Timeouts,
    limits: Limits<'_>,
    mut connected: Option<watch::Receiver<()>>,
) -> Result<Vec<u8>> {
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
    let mut retried = false;
    let (mut bytes, permit) = loop {
        match download_once(
            client,
            &url,
            authenticated,
            thumbnail.is_some(),
            cap,
            timeouts,
            limits,
            &mut connected,
        )
        .await
        {
            Ok(done) => break done,
            Err(AttemptError::Reconnected) if !retried => {
                retried = true;
                tracing::debug!("retrying media download after reconnect");
                continue;
            }
            Err(AttemptError::Reconnected) => {
                bail!("the connection changed while downloading");
            }
            Err(AttemptError::Failed(err)) => return Err(err),
        }
    };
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
pub struct CappedMediaFetcher {
    connected: Option<watch::Receiver<()>>,
}

impl CappedMediaFetcher {
    pub fn shared() -> Arc<dyn MediaFetcher> {
        Arc::new(Self::default())
    }

    /// A fetcher that aborts stalled downloads and retries them once when
    /// `connected` changes (for example after sync reconnects).
    pub fn with_reconnect(connected: watch::Receiver<()>) -> Arc<dyn MediaFetcher> {
        Arc::new(Self {
            connected: Some(connected),
        })
    }
}

impl MediaFetcher for CappedMediaFetcher {
    fn fetch_media_content<'a>(
        &'a self,
        client: &'a Client,
        request: &'a MediaRequestParameters,
        _: Option<SharedObservable<TransmissionProgress>>,
    ) -> BoxFuture<'a, Result<Vec<u8>, matrix_sdk::Error>> {
        let connected = self.connected.clone();
        Box::pin(async move {
            fetch(client, request, connected)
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
    fn download_growth_stops_at_the_announced_size_or_cap() {
        // Scale down a 192 MiB buffer that would otherwise grow to 384 MiB.
        for (announced, expected) in [(Some(200), 200), (None, 256), (Some(180), 256)] {
            let mut bytes = vec![1; 192];
            append_chunk(&mut bytes, &[2; 8], announced, 256);
            assert_eq!(bytes.capacity(), expected);
            assert_eq!(&bytes[..192], &[1; 192]);
            assert_eq!(&bytes[192..], &[2; 8]);
        }
    }

    #[test]
    fn a_large_announcement_does_not_preallocate_the_body() {
        let mut bytes = Vec::new();
        append_chunk(&mut bytes, &[1; 16], Some(4096), 4096);
        assert!(bytes.capacity() < 4096);
    }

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

    #[cfg(not(target_family = "wasm"))]
    mod network {
        use std::sync::atomic::{AtomicUsize, Ordering};

        use matrix_sdk::authentication::matrix::MatrixSession;
        use matrix_sdk::ruma::api::MatrixVersion;
        use matrix_sdk::ruma::{device_id, user_id};
        use matrix_sdk::{SessionMeta, SessionTokens};
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        use tokio::net::{TcpListener, TcpStream};
        use tokio::sync::Notify;
        use web_time::Instant;

        use super::*;

        /// Guard that aborts a spawned server loop and wakes held sockets on drop.
        struct ServerGuard {
            base_url: String,
            accept_task: tokio::task::JoinHandle<()>,
            shutdown: Arc<Notify>,
        }

        impl Drop for ServerGuard {
            fn drop(&mut self) {
                self.accept_task.abort();
                self.shutdown.notify_waiters();
            }
        }

        async fn read_request_head(socket: &mut TcpStream) -> Option<(String, String)> {
            let mut buf = Vec::with_capacity(512);
            let mut chunk = [0u8; 512];
            loop {
                let n = socket.read(&mut chunk).await.ok()?;
                if n == 0 {
                    return None;
                }
                buf.extend_from_slice(&chunk[..n]);
                if buf.windows(4).any(|w| w == b"\r\n\r\n") || buf.len() > 16 * 1024 {
                    break;
                }
            }
            let head = String::from_utf8_lossy(&buf).into_owned();
            let path = head.lines().next()?.split_whitespace().nth(1)?.to_owned();
            Some((path, head))
        }

        /// Non-generic mock server behavior to keep test compilation lightweight.
        #[derive(Clone)]
        enum Mode {
            /// Holds all non-`/healthy` requests open forever (notifying once
            /// `PARALLEL_FILES` sockets connect); answers `/healthy` immediately.
            BlackholeAndHealthy {
                connected: Arc<AtomicUsize>,
                all_connected: Arc<Notify>,
            },
            /// Pure zero-read blackhole: accepts TCP and never reads or writes.
            ZeroReadBlackhole,
            /// Attempt 0 sends headers + `partial` then stalls; attempt 1 sends `hello world`.
            MidBodyStallThenOk {
                attempts: Arc<AtomicUsize>,
                stalled: Arc<Notify>,
            },
            /// Sends headers immediately, then 5 × 4-byte chunks 70 ms apart.
            SlowStream,
            /// Handles `/fast`, `/needs-refresh` (401 until `fresh-token`), and `/_matrix/client/v3/refresh`.
            AuthRefresh { refreshes: Arc<AtomicUsize> },
            /// Multi-route server for retry cap, `PARALLEL_BIG` release, and stale reconnects.
            RetryAndBig {
                attempts: Arc<AtomicUsize>,
                ready: Arc<Notify>,
            },
        }

        async fn handle_connection(mut socket: TcpStream, mode: Mode, shutdown: Arc<Notify>) {
            if matches!(mode, Mode::ZeroReadBlackhole) {
                shutdown.notified().await;
                return;
            }
            let Some((path, head)) = read_request_head(&mut socket).await else {
                return;
            };
            match mode {
                Mode::ZeroReadBlackhole => unreachable!(),
                Mode::BlackholeAndHealthy {
                    connected,
                    all_connected,
                } => {
                    if path.contains("/healthy") {
                        let _ = socket
                            .write_all(
                                b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\nConnection: close\r\n\r\nhealthy-ok",
                            )
                            .await;
                        let _ = socket.flush().await;
                        return;
                    }
                    if connected.fetch_add(1, Ordering::AcqRel) + 1 == PARALLEL_FILES {
                        all_connected.notify_one();
                    }
                    shutdown.notified().await;
                }
                Mode::MidBodyStallThenOk { attempts, stalled } => {
                    if attempts.fetch_add(1, Ordering::AcqRel) == 0 {
                        let _ = socket
                            .write_all(
                                b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\nConnection: close\r\n\r\npartial",
                            )
                            .await;
                        let _ = socket.flush().await;
                        stalled.notify_one();
                        shutdown.notified().await;
                    } else {
                        let _ = socket
                            .write_all(
                                b"HTTP/1.1 200 OK\r\nContent-Length: 11\r\nConnection: close\r\n\r\nhello world",
                            )
                            .await;
                        let _ = socket.flush().await;
                    }
                }
                Mode::SlowStream => {
                    let _ = socket
                        .write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Length: 20\r\nConnection: close\r\n\r\n",
                        )
                        .await;
                    let _ = socket.flush().await;
                    for _ in 0..5 {
                        tokio::time::sleep(Duration::from_millis(70)).await;
                        let _ = socket.write_all(b"abcd").await;
                        let _ = socket.flush().await;
                    }
                }
                Mode::AuthRefresh { refreshes } => {
                    if path == "/_matrix/client/v3/refresh" {
                        refreshes.fetch_add(1, Ordering::AcqRel);
                        let body = r#"{"access_token":"fresh-token","refresh_token":"refresh-2"}"#;
                        let reply = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        let _ = socket.write_all(reply.as_bytes()).await;
                    } else if path.contains("/fast") {
                        let _ = socket
                            .write_all(
                                b"HTTP/1.1 200 OK\r\nContent-Length: 7\r\nConnection: close\r\n\r\nfast-ok",
                            )
                            .await;
                    } else if path.contains("/needs-refresh") {
                        let authorized = head.lines().any(|line| {
                            line.eq_ignore_ascii_case("authorization: bearer fresh-token")
                        });
                        if authorized {
                            let _ = socket
                                .write_all(
                                    b"HTTP/1.1 200 OK\r\nContent-Length: 12\r\nConnection: close\r\n\r\nrefreshed-ok",
                                )
                                .await;
                        } else {
                            let _ = socket
                                .write_all(
                                    b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}",
                                )
                                .await;
                        }
                    }
                    let _ = socket.flush().await;
                }
                Mode::RetryAndBig { attempts, ready } => {
                    if path.contains("/always-dead") {
                        attempts.fetch_add(1, Ordering::AcqRel);
                        ready.notify_one();
                        shutdown.notified().await;
                    } else if path.contains("/big-stall") {
                        if attempts.fetch_add(1, Ordering::AcqRel) == 0 {
                            let _ = socket
                                .write_all(
                                    b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n5\r\nhello\r\n",
                                )
                                .await;
                            let _ = socket.flush().await;
                            ready.notify_one();
                            shutdown.notified().await;
                        } else {
                            let _ = socket
                                .write_all(
                                    b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nfinal",
                                )
                                .await;
                            let _ = socket.flush().await;
                        }
                    } else if path.contains("/once-ok") {
                        attempts.fetch_add(1, Ordering::AcqRel);
                        tokio::time::sleep(Duration::from_millis(30)).await;
                        let _ = socket
                            .write_all(
                                b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
                            )
                            .await;
                        let _ = socket.flush().await;
                    }
                }
            }
        }

        async fn spawn_server(mode: Mode) -> ServerGuard {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let shutdown = Arc::new(Notify::new());
            let shutdown_for_loop = shutdown.clone();
            let accept_task = tokio::spawn(async move {
                loop {
                    let Ok((socket, _)) = listener.accept().await else {
                        break;
                    };
                    let mode = mode.clone();
                    let shutdown = shutdown_for_loop.clone();
                    tokio::spawn(handle_connection(socket, mode, shutdown));
                }
            });
            ServerGuard {
                base_url: format!("http://{addr}"),
                accept_task,
                shutdown,
            }
        }

        #[allow(clippy::disallowed_methods)]
        async fn test_client(homeserver: &str) -> Client {
            crate::call::install_tls_provider();
            Client::builder()
                .homeserver_url(homeserver)
                .server_versions([MatrixVersion::V1_11])
                .build()
                .await
                .unwrap()
        }

        fn file_request(id: &str) -> MediaRequestParameters {
            MediaRequestParameters {
                source: MediaSource::Plain(format!("mxc://example.org/{id}").into()),
                format: MediaFormat::File,
            }
        }

        /// 16 dead TCP blackhole requests exhaust every `PARALLEL` slot while a
        /// 17th healthy download queues behind them. Triggering sync reconnect
        /// aborts the dead sockets, releases their permits immediately, and lets
        /// the 17th healthy download finish in milliseconds (instead of hanging
        /// up to 24 hours).
        #[tokio::test]
        async fn blackhole_exhaustion_recovers_on_reconnect_without_leaking_permits() {
            let all_blackholed = Arc::new(Notify::new());
            let server = spawn_server(Mode::BlackholeAndHealthy {
                connected: Arc::new(AtomicUsize::new(0)),
                all_connected: all_blackholed.clone(),
            })
            .await;

            let client = test_client(&server.base_url).await;
            let parallel = Arc::new(Semaphore::new(PARALLEL_FILES));
            let parallel_big = Arc::new(Semaphore::new(PARALLEL_BIG_FILES));
            let (connected_tx, _) = watch::channel(());

            let mut dead_tasks = Vec::with_capacity(PARALLEL_FILES);
            for i in 0..PARALLEL_FILES {
                let client = client.clone();
                let parallel = parallel.clone();
                let parallel_big = parallel_big.clone();
                let rx = connected_tx.subscribe();
                dead_tasks.push(tokio::spawn(async move {
                    let limits = Limits {
                        parallel: &parallel,
                        parallel_big: &parallel_big,
                    };
                    fetch_with(
                        &client,
                        &file_request(&format!("dead-{i}")),
                        Timeouts::default(),
                        limits,
                        Some(rx),
                    )
                    .await
                }));
            }

            tokio::time::timeout(Duration::from_secs(5), all_blackholed.notified())
                .await
                .expect("all 16 blackhole sockets should connect");
            assert_eq!(parallel.available_permits(), 0);

            // Queue the 17th healthy request while all 16 permits are saturated.
            let healthy_client = client.clone();
            let healthy_parallel = parallel.clone();
            let healthy_big = parallel_big.clone();
            let healthy_rx = connected_tx.subscribe();
            let healthy_task = tokio::spawn(async move {
                let limits = Limits {
                    parallel: &healthy_parallel,
                    parallel_big: &healthy_big,
                };
                fetch_with(
                    &healthy_client,
                    &file_request("healthy"),
                    Timeouts::default(),
                    limits,
                    Some(healthy_rx),
                )
                .await
            });

            tokio::time::sleep(Duration::from_millis(30)).await;
            assert!(
                !healthy_task.is_finished(),
                "17th request should be queued behind the 16 dead permits"
            );

            // Sync reconnects -> dead sockets abort & drop permits -> 17th wins FIFO slot.
            let reconnect_at = Instant::now();
            connected_tx.send_replace(());
            let bytes = tokio::time::timeout(Duration::from_secs(2), healthy_task)
                .await
                .expect("17th healthy download should recover right after reconnect")
                .unwrap()
                .unwrap();
            let elapsed = reconnect_at.elapsed();
            assert_eq!(bytes, b"healthy-ok");
            assert!(
                elapsed < Duration::from_secs(1),
                "expected <1s recovery after reconnect, took {elapsed:?}"
            );
            eprintln!(
                "[bench] 16-blackhole + 17th healthy reconnect recovery: {:.2} ms",
                elapsed.as_secs_f64() * 1000.0
            );

            // Abort the 16 permanently-dead retries and confirm zero permit leaks.
            for task in dead_tasks {
                task.abort();
                let _ = task.await;
            }
            assert_eq!(parallel.available_permits(), PARALLEL_FILES);
            assert_eq!(parallel_big.available_permits(), PARALLEL_BIG_FILES);
        }

        /// Even without any reconnect signal, 16 dead TCP blackhole sockets
        /// expire at `header_timeout` (not 24h) and unblock the 17th healthy request.
        #[tokio::test]
        async fn blackhole_exhaustion_recovers_via_header_timeout_without_reconnect() {
            let all_blackholed = Arc::new(Notify::new());
            let server = spawn_server(Mode::BlackholeAndHealthy {
                connected: Arc::new(AtomicUsize::new(0)),
                all_connected: all_blackholed.clone(),
            })
            .await;

            let client = test_client(&server.base_url).await;
            let parallel = Arc::new(Semaphore::new(PARALLEL_FILES));
            let parallel_big = Arc::new(Semaphore::new(PARALLEL_BIG_FILES));
            let header_timeout = Duration::from_millis(200);
            let timeouts = Timeouts {
                header: header_timeout,
                stall: STALL,
            };

            let mut dead_tasks = Vec::with_capacity(PARALLEL_FILES);
            for i in 0..PARALLEL_FILES {
                let client = client.clone();
                let parallel = parallel.clone();
                let parallel_big = parallel_big.clone();
                dead_tasks.push(tokio::spawn(async move {
                    let limits = Limits {
                        parallel: &parallel,
                        parallel_big: &parallel_big,
                    };
                    fetch_with(
                        &client,
                        &file_request(&format!("dead-{i}")),
                        timeouts,
                        limits,
                        None,
                    )
                    .await
                }));
            }

            tokio::time::timeout(Duration::from_secs(5), all_blackholed.notified())
                .await
                .expect("all 16 blackhole sockets should connect");
            let queued_at = Instant::now();

            let healthy = fetch_with(
                &client,
                &file_request("healthy"),
                timeouts,
                Limits {
                    parallel: &parallel,
                    parallel_big: &parallel_big,
                },
                None,
            )
            .await
            .expect("17th healthy download should complete after header timeout");
            let elapsed = queued_at.elapsed();
            assert_eq!(healthy, b"healthy-ok");
            assert!(
                elapsed < Duration::from_secs(2),
                "expected recovery near {header_timeout:?}, took {elapsed:?}"
            );
            eprintln!(
                "[bench] 16-blackhole + 17th healthy header-timeout recovery ({header_timeout:?} budget): {:.2} ms",
                elapsed.as_secs_f64() * 1000.0
            );

            for task in dead_tasks {
                let err = task.await.unwrap().unwrap_err();
                assert!(
                    err.to_string().contains("did not answer in time"),
                    "unexpected error: {err:#}"
                );
            }
            assert_eq!(parallel.available_permits(), PARALLEL_FILES);
            assert_eq!(parallel_big.available_permits(), PARALLEL_BIG_FILES);
        }

        /// Pure zero-read TCP blackhole (accepts socket, never reads or writes a
        /// single byte): `get_media` must fail at `header_timeout`, not 24 hours.
        #[tokio::test]
        async fn zero_read_tcp_blackhole_times_out_at_header_timeout() {
            let server = spawn_server(Mode::ZeroReadBlackhole).await;
            let client = test_client(&server.base_url).await;
            let url =
                media_url(&client.homeserver(), "mxc://example.org/silent", true, None).unwrap();
            let started = Instant::now();
            let err = get_media(&client, &url, true, Duration::from_millis(150), &mut None)
                .await
                .unwrap_err();
            let elapsed = started.elapsed();
            assert!(
                err.to_string().contains("did not answer in time"),
                "{err:#}"
            );
            assert!(elapsed < Duration::from_secs(2), "{elapsed:?}");
            eprintln!(
                "[bench] zero-read TCP blackhole header timeout (150 ms budget): {:.2} ms",
                elapsed.as_secs_f64() * 1000.0
            );
        }

        /// Server sends headers + 1 chunk then stalls forever; triggering
        /// reconnect aborts the stalled body read and succeeds on a fresh
        /// connection in milliseconds instead of waiting for the 60s `STALL`.
        #[tokio::test]
        async fn mid_body_stall_recovers_on_reconnect_instead_of_60s_stall() {
            let attempts = Arc::new(AtomicUsize::new(0));
            let stalled = Arc::new(Notify::new());
            let server = spawn_server(Mode::MidBodyStallThenOk {
                attempts: attempts.clone(),
                stalled: stalled.clone(),
            })
            .await;

            let client = test_client(&server.base_url).await;
            let parallel = Arc::new(Semaphore::new(PARALLEL_FILES));
            let parallel_big = Arc::new(Semaphore::new(PARALLEL_BIG_FILES));
            let (connected_tx, rx) = watch::channel(());

            let parallel_for_task = parallel.clone();
            let big_for_task = parallel_big.clone();
            let download = tokio::spawn(async move {
                let limits = Limits {
                    parallel: &parallel_for_task,
                    parallel_big: &big_for_task,
                };
                // Real production 30s header & 60s STALL timeouts!
                fetch_with(
                    &client,
                    &file_request("mid-stall"),
                    Timeouts::default(),
                    limits,
                    Some(rx),
                )
                .await
            });

            tokio::time::timeout(Duration::from_secs(5), stalled.notified())
                .await
                .expect("attempt 1 should send headers and first chunk");
            // Give the client a moment to consume the first chunk and enter the stall wait.
            tokio::time::sleep(Duration::from_millis(25)).await;
            assert!(!download.is_finished());

            let reconnect_at = Instant::now();
            connected_tx.send_replace(());
            let bytes = tokio::time::timeout(Duration::from_secs(2), download)
                .await
                .expect("mid-body stall should recover immediately on reconnect")
                .unwrap()
                .unwrap();
            let elapsed = reconnect_at.elapsed();
            assert_eq!(bytes, b"hello world");
            assert_eq!(attempts.load(Ordering::Acquire), 2);
            assert!(
                elapsed < Duration::from_secs(1),
                "expected fast reconnect recovery vs 60s STALL, took {elapsed:?}"
            );
            assert_eq!(parallel.available_permits(), PARALLEL_FILES);
            assert_eq!(parallel_big.available_permits(), PARALLEL_BIG_FILES);
            eprintln!(
                "[bench] mid-body stall + reconnect recovery (vs 60,000 ms STALL): {:.2} ms",
                elapsed.as_secs_f64() * 1000.0
            );
        }

        /// Headers arrive quickly, then body chunks stream over a duration
        /// longer than `header_timeout`: download must still succeed.
        #[tokio::test]
        async fn slow_legitimate_download_longer_than_header_timeout_succeeds() {
            let server = spawn_server(Mode::SlowStream).await;
            let client = test_client(&server.base_url).await;
            let parallel = Semaphore::new(PARALLEL_FILES);
            let parallel_big = Semaphore::new(PARALLEL_BIG_FILES);
            let timeouts = Timeouts {
                header: Duration::from_millis(150),
                stall: Duration::from_millis(500),
            };
            let started = Instant::now();
            let bytes = fetch_with(
                &client,
                &file_request("slow-stream"),
                timeouts,
                Limits {
                    parallel: &parallel,
                    parallel_big: &parallel_big,
                },
                None,
            )
            .await
            .expect("slow download delivering chunks steadily must succeed");
            assert_eq!(bytes, b"abcdabcdabcdabcdabcd");
            assert!(
                started.elapsed() > timeouts.header,
                "body duration ({:?}) should exceed header_timeout ({:?})",
                started.elapsed(),
                timeouts.header
            );
            assert_eq!(parallel.available_permits(), PARALLEL_FILES);
            assert_eq!(parallel_big.available_permits(), PARALLEL_BIG_FILES);
        }

        /// Healthy fast download and 401 access-token refresh continue to work
        /// cleanly through `CappedMediaFetcher::with_reconnect`.
        #[tokio::test]
        async fn healthy_download_and_401_token_refresh_succeed() {
            let refreshes = Arc::new(AtomicUsize::new(0));
            let server = spawn_server(Mode::AuthRefresh {
                refreshes: refreshes.clone(),
            })
            .await;

            crate::call::install_tls_provider();
            #[allow(clippy::disallowed_methods)]
            let client = Client::builder()
                .homeserver_url(&server.base_url)
                .server_versions([MatrixVersion::V1_11])
                .handle_refresh_tokens()
                .build()
                .await
                .unwrap();
            client
                .restore_session(MatrixSession {
                    meta: SessionMeta {
                        user_id: user_id!("@me:example.org").to_owned(),
                        device_id: device_id!("DEVICE").to_owned(),
                    },
                    tokens: SessionTokens {
                        access_token: "stale-token".into(),
                        refresh_token: Some("refresh-1".into()),
                    },
                })
                .await
                .unwrap();

            let (_tx, rx) = watch::channel(());
            client
                .set_media_fetcher(CappedMediaFetcher::with_reconnect(rx))
                .await;

            let fast = client
                .media()
                .get_media_content(&file_request("fast"), false)
                .await
                .unwrap();
            assert_eq!(fast, b"fast-ok");

            let refreshed = client
                .media()
                .get_media_content(&file_request("needs-refresh"), false)
                .await
                .unwrap();
            assert_eq!(refreshed, b"refreshed-ok");
            assert_eq!(refreshes.load(Ordering::Acquire), 1);
        }

        /// Reconnect retries at most once (no infinite retry loop), releases
        /// `PARALLEL` / `PARALLEL_BIG` permits cleanly, and ignores stale
        /// reconnects fired before the request started or dropped senders.
        #[tokio::test]
        async fn reconnect_retries_at_most_once_and_releases_big_permits() {
            let attempts = Arc::new(AtomicUsize::new(0));
            let connected_notify = Arc::new(Notify::new());
            let server = spawn_server(Mode::RetryAndBig {
                attempts: attempts.clone(),
                ready: connected_notify.clone(),
            })
            .await;

            let client = test_client(&server.base_url).await;
            let parallel = Arc::new(Semaphore::new(PARALLEL_FILES));
            let parallel_big = Arc::new(Semaphore::new(PARALLEL_BIG_FILES));

            // 1. Two reconnects on a permanently dead server fail after 2 attempts (1 retry).
            let (tx, rx) = watch::channel(());
            let c1 = client.clone();
            let p1 = parallel.clone();
            let b1 = parallel_big.clone();
            let dead = tokio::spawn(async move {
                fetch_with(
                    &c1,
                    &file_request("always-dead"),
                    Timeouts::default(),
                    Limits {
                        parallel: &p1,
                        parallel_big: &b1,
                    },
                    Some(rx),
                )
                .await
            });
            tokio::time::timeout(Duration::from_secs(5), connected_notify.notified())
                .await
                .unwrap();
            tx.send_replace(());
            tokio::time::timeout(Duration::from_secs(5), connected_notify.notified())
                .await
                .unwrap();
            tx.send_replace(());
            let err = tokio::time::timeout(Duration::from_secs(2), dead)
                .await
                .unwrap()
                .unwrap()
                .unwrap_err();
            assert!(err.to_string().contains("connection changed"), "{err:#}");
            assert_eq!(attempts.load(Ordering::Acquire), 2);
            assert_eq!(parallel.available_permits(), PARALLEL_FILES);
            assert_eq!(parallel_big.available_permits(), PARALLEL_BIG_FILES);

            // 2. Big (unknown-length) file transfers permit to `PARALLEL_BIG`,
            //    aborts cleanly on reconnect, and restores both semaphores.
            attempts.store(0, Ordering::Release);
            let (tx, rx) = watch::channel(());
            let c2 = client.clone();
            let p2 = parallel.clone();
            let b2 = parallel_big.clone();
            let big = tokio::spawn(async move {
                fetch_with(
                    &c2,
                    &file_request("big-stall"),
                    Timeouts::default(),
                    Limits {
                        parallel: &p2,
                        parallel_big: &b2,
                    },
                    Some(rx),
                )
                .await
            });
            tokio::time::timeout(Duration::from_secs(5), connected_notify.notified())
                .await
                .unwrap();
            tokio::time::sleep(Duration::from_millis(25)).await;
            assert_eq!(parallel.available_permits(), PARALLEL_FILES);
            assert_eq!(parallel_big.available_permits(), PARALLEL_BIG_FILES - 1);
            tx.send_replace(());
            let bytes = tokio::time::timeout(Duration::from_secs(2), big)
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            assert_eq!(bytes, b"final");
            assert_eq!(parallel.available_permits(), PARALLEL_FILES);
            assert_eq!(parallel_big.available_permits(), PARALLEL_BIG_FILES);

            // 3. Stale reconnect before start & dropped sender mid-flight do not abort.
            attempts.store(0, Ordering::Release);
            let (tx, rx) = watch::channel(());
            tx.send_replace(());
            drop(tx);
            let ok = fetch_with(
                &client,
                &file_request("once-ok"),
                Timeouts::default(),
                Limits {
                    parallel: &parallel,
                    parallel_big: &parallel_big,
                },
                Some(rx),
            )
            .await
            .unwrap();
            assert_eq!(ok, b"ok");
            assert_eq!(attempts.load(Ordering::Acquire), 1);
        }
    }
}
