//! Authenticated Matrix media requests and a bounded process-wide byte cache.
use crate::service::{Core, CoreFuture};
use anyhow::{Result, bail};
use matrix_sdk::{
    Client,
    media::{MediaFormat, MediaRequestParameters, MediaThumbnailSettings},
    ruma::{
        OwnedMxcUri, UInt, api::client::media::get_content_thumbnail::v3::Method,
        events::room::MediaSource,
    },
};
use matrix_sdk_base::media::store::IgnoreMediaRetentionPolicy;
use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex as StdMutex, OnceLock, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
};
use tokio::sync::watch;
use web_time::{Duration, Instant};

// The SDK keeps downloads on disk, and the UI keeps the pictures it shows
// decoded. This holds the files of Matrix media and link cards that were used
// a moment ago, for when several views ask one after the other.
const CACHE_LIMIT: usize = 8 * 1024 * 1024;
const CACHE_ENTRIES: usize = 512;
/// A single file larger than this goes with its last reader.
const CACHE_LARGEST: usize = CACHE_LIMIT / 4;
/// How long a file stays after its last use.
const CACHE_AGE: Duration = Duration::from_secs(120);
static CACHE: OnceLock<StdMutex<ByteLru>> = OnceLock::new();
type InflightResult<T> = Option<std::result::Result<T, String>>;
pub(crate) type Downloads<K, T> =
    OnceLock<StdMutex<HashMap<K, watch::Receiver<InflightResult<T>>>>>;
static INFLIGHT: Downloads<String, Arc<Vec<u8>>> = OnceLock::new();

struct Entry {
    value: Arc<Vec<u8>>,
    used: Instant,
}

/// The front of the map is the file used longest ago. The byte limit
/// counts the allocated buffers, including any unused capacity.
struct ByteLru {
    entries: hashlink::LinkedHashMap<String, Entry>,
    bytes: usize,
    max_bytes: usize,
    max_entries: usize,
    max_value: usize,
}

impl ByteLru {
    fn new(max_bytes: usize, max_entries: usize) -> Self {
        Self {
            entries: Default::default(),
            bytes: 0,
            max_bytes,
            max_entries,
            max_value: max_bytes,
        }
    }

    fn largest(mut self, max_value: usize) -> Self {
        self.max_value = max_value;
        self
    }

    fn len(&self) -> usize {
        self.entries.len()
    }

    fn bytes(&self) -> usize {
        self.bytes
    }

    fn get(&mut self, key: &str) -> Option<Arc<Vec<u8>>> {
        let entry = self.entries.to_back(key)?;
        entry.used = Instant::now();
        Some(entry.value.clone())
    }

    fn evict_oldest(&mut self) {
        let (_, entry) = self.entries.pop_front().expect("nonempty cache");
        self.bytes -= entry.value.capacity();
    }

    fn drop_unused_since(&mut self, limit: Instant) {
        while self
            .entries
            .front()
            .is_some_and(|(_, oldest)| oldest.used <= limit)
        {
            self.evict_oldest();
        }
        if self.entries.is_empty() {
            self.entries = Default::default();
        }
    }

    fn insert(&mut self, key: String, value: Arc<Vec<u8>>) {
        if let Some(old) = self.entries.remove(&key) {
            self.bytes -= old.value.capacity();
        }
        let size = value.capacity();
        if size > self.max_value.min(self.max_bytes) || self.max_entries == 0 {
            return;
        }
        while self.len() >= self.max_entries || self.bytes > self.max_bytes - size {
            self.evict_oldest();
        }
        self.entries.insert(
            key,
            Entry {
                value,
                used: Instant::now(),
            },
        );
        self.bytes += size;
    }
}

fn media_cache() -> &'static StdMutex<ByteLru> {
    CACHE.get_or_init(|| {
        StdMutex::new(ByteLru::new(CACHE_LIMIT, CACHE_ENTRIES).largest(CACHE_LARGEST))
    })
}

fn cached(key: &str) -> Option<Arc<Vec<u8>>> {
    media_cache()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(key)
}

/// Keeps `bytes` for a while. Call within the runtime: a task drops what is not
/// used any more, and ends with the last entry.
fn cache(key: String, bytes: Arc<Vec<u8>>) {
    static SWEEPING: AtomicBool = AtomicBool::new(false);
    let mut cache = media_cache().lock().unwrap_or_else(PoisonError::into_inner);
    cache.insert(key, bytes);
    // Changed only with the cache locked, so no entry is left without a task.
    if cache.len() == 0 || SWEEPING.swap(true, Ordering::Relaxed) {
        return;
    }
    drop(cache);
    crate::tasks::spawn(async {
        loop {
            crate::tasks::time::sleep(CACHE_AGE / 2).await;
            let mut cache = media_cache().lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(limit) = Instant::now().checked_sub(CACHE_AGE) {
                cache.drop_unused_since(limit);
            }
            if cache.len() == 0 {
                SWEEPING.store(false, Ordering::Relaxed);
                return;
            }
        }
    });
}

/// Drops all of it, for when nobody looks at the app.
pub(crate) fn clear_cache() {
    media_cache()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .drop_unused_since(Instant::now());
}

/// The files kept and their bytes.
pub(crate) fn cache_size() -> (usize, usize) {
    let cache = media_cache().lock().unwrap_or_else(PoisonError::into_inner);
    (cache.len(), cache.bytes())
}

/// Rounds requested dimensions up to stable sizes to improve media cache hits.
pub fn rounded_thumbnail_size(size: u32) -> u32 {
    [32, 64, 96, 128, 256]
        .into_iter()
        .find(|bucket| size <= *bucket)
        .unwrap_or(256)
}
/// Server names of the URIs Diddy makes up to keep files of its own in the
/// SDK's media store. One from outside is refused: it could read or fill such
/// a file.
pub(crate) const WEB_PICTURE_SERVER: &str = "web-picture.invalid";
pub(crate) const ENCRYPTED_MEDIA_SERVER: &str = "encrypted-media.invalid";
/// Marks, not files: see [`crate::moving_picture`].
pub(crate) const STILL_PICTURE_SERVER: &str = "still-picture.invalid";
/// The SDK's server name for attachments that are not uploaded yet.
const LOCAL_SERVER: &str = "send-queue.localhost";

fn server_of(uri: &str) -> Option<&str> {
    uri.strip_prefix("mxc://")?.split('/').next()
}

pub(crate) fn validate_mxc(uri: &str) -> Result<OwnedMxcUri> {
    if !uri.starts_with("mxc://")
        || uri[6..].split('/').count() != 2
        || uri[6..].split('/').any(str::is_empty)
    {
        bail!("invalid MXC URI");
    }
    if matches!(
        server_of(uri),
        Some(WEB_PICTURE_SERVER | ENCRYPTED_MEDIA_SERVER | STILL_PICTURE_SERVER)
    ) {
        bail!("reserved MXC URI");
    }
    Ok(OwnedMxcUri::from(uri))
}

/// [`validate_mxc`] for the file of an encrypted source.
pub(crate) fn validate_encrypted_url(uri: &str) -> Result<()> {
    validate_mxc(uri)?;
    // The SDK reads a local URI from its store without decrypting or checking
    // the hash. Our own unsent attachments are never encrypted sources.
    if server_of(uri) == Some(LOCAL_SERVER) {
        bail!("invalid MXC URI of an encrypted file");
    }
    Ok(())
}

/// Largest file the SDK's on-disk SQLite media cache accepts (matched by
/// `MediaRetentionPolicy::with_max_file_size` in `service.rs`). Larger files
/// are skipped before cloning `bytes`, avoiding a 2× memory peak.
pub(crate) const MAX_STORED_MEDIA_BYTES: usize = 20 * 1024 * 1024;

/// The bytes of `request` in the account's media store, or what `fetch` gets,
/// which is then stored there.
pub(crate) async fn stored(
    client: Option<&Client>,
    request: &MediaRequestParameters,
    fetch: impl Future<Output = Result<Vec<u8>>>,
) -> Result<Vec<u8>> {
    if let Some(client) = client
        && let Ok(store) = client.media_store().lock().await
        && let Ok(Some(bytes)) = store.get_media_content(request).await
    {
        return Ok(bytes);
    }
    let bytes = fetch.await?;
    if let Some(client) = client
        && bytes.len() <= MAX_STORED_MEDIA_BYTES
    {
        let stored = async {
            let store = client
                .media_store()
                .lock()
                .await
                .map_err(crate::tasks::error)?;
            store
                .add_media_content(request, bytes.clone(), IgnoreMediaRetentionPolicy::No)
                .await
                .map_err(crate::tasks::error)?;
            anyhow::Ok(())
        };
        if let Err(err) = stored.await {
            tracing::debug!("a file could not be stored: {err:#}");
        }
    }
    Ok(bytes)
}

/// Downloads `request` through the SDK's media store.
///
/// That store knows a file by its URL alone and answers before the file is
/// decrypted and its hash checked. So an encrypted file never goes in or comes
/// out under its URL, where a plain message could have put anything: it is
/// kept under a name that covers its key, IV and hash.
async fn media_content(client: &Client, request: &MediaRequestParameters) -> Result<Vec<u8>> {
    let download = |use_store| async move {
        client
            .media()
            .get_media_content(request, use_store)
            .await
            .map_err(crate::tasks::error)
    };
    if matches!(request.source, MediaSource::Plain(_)) {
        return download(true).await;
    }
    let own = MediaRequestParameters {
        source: MediaSource::Plain(crate::media_stream::source_name(&request.source)?.into()),
        format: MediaFormat::File,
    };
    stored(Some(client), &own, download(false)).await
}

impl Core {
    /// Fetches a cropped thumbnail with authenticated access and cache deduplication.
    pub fn fetch_thumbnail(
        &self,
        mxc_uri: String,
        width: u32,
        height: u32,
    ) -> CoreFuture<Arc<Vec<u8>>> {
        self.thumbnail(mxc_uri, width, height, false)
    }

    /// [`Core::fetch_thumbnail`], but moving where the picture does: a GIF or
    /// animated WebP comes back animated from servers that support it
    /// (Matrix 1.11, `animated=true`), a still one from the others: then only
    /// the original moves ([`Core::fetch_moving_original`]).
    pub fn fetch_animated_thumbnail(
        &self,
        mxc_uri: String,
        width: u32,
        height: u32,
    ) -> CoreFuture<Arc<Vec<u8>>> {
        self.thumbnail(mxc_uri, width, height, true)
    }

    fn thumbnail(
        &self,
        mxc_uri: String,
        width: u32,
        height: u32,
        animated: bool,
    ) -> CoreFuture<Arc<Vec<u8>>> {
        let width = rounded_thumbnail_size(width);
        let height = rounded_thumbnail_size(height);
        let mut settings = MediaThumbnailSettings::with_method(
            Method::Crop,
            UInt::new(u64::from(width)).unwrap_or(UInt::MAX),
            UInt::new(u64::from(height)).unwrap_or(UInt::MAX),
        );
        settings.animated = animated;
        let suffix = if animated { ":animated" } else { "" };
        self.fetch_cached(
            mxc_uri,
            format!("thumb:{width}x{height}{suffix}"),
            MediaFormat::Thumbnail(settings),
        )
    }

    /// Fetches a downscaled copy that keeps the aspect ratio, for wide
    /// pictures such as profile banners. Not rounded like square thumbnails;
    /// pass one of the sizes servers pre-generate (e.g. 800x600).
    pub fn fetch_scaled_thumbnail(
        &self,
        mxc_uri: String,
        width: u32,
        height: u32,
    ) -> CoreFuture<Arc<Vec<u8>>> {
        self.fetch_cached(
            mxc_uri,
            format!("scale:{width}x{height}"),
            MediaFormat::Thumbnail(MediaThumbnailSettings::with_method(
                Method::Scale,
                UInt::from(width),
                UInt::from(height),
            )),
        )
    }
    pub fn fetch_media(&self, mxc_uri: String) -> CoreFuture<Arc<Vec<u8>>> {
        self.fetch_cached(mxc_uri, "file".into(), MediaFormat::File)
    }
    fn fetch_cached(
        &self,
        uri: String,
        format_key: String,
        format: MediaFormat,
    ) -> CoreFuture<Arc<Vec<u8>>> {
        let core = self.clone();
        self.run(async move {
            let parsed = validate_mxc(&uri)?;
            let key = format!("{uri}:{format_key}");
            core.fetch_cached_source(key, MediaSource::Plain(parsed), format)
                .await
        })
    }

    /// Looks `key` up in the cache and downloads `source` on a miss. The cache
    /// lock is not held during the download, so a big file does not stall
    /// avatars; concurrent requests for the same account and source share one
    /// download.
    pub(crate) async fn fetch_cached_source(
        &self,
        key: String,
        source: MediaSource,
        format: MediaFormat,
    ) -> Result<Arc<Vec<u8>>> {
        let scoped_key = format!("{}:{key}", self.account_id());
        shared_download(scoped_key, async {
            let client = self.client().await?;
            media_content(&client, &MediaRequestParameters { source, format }).await
        })
        .await
    }
}

/// Matrix media and web pictures use distinct cache keys. Only the leader
/// polls its download. If it is cancelled a waiter takes its place.
pub(crate) async fn shared_download(
    key: String,
    fetch: impl Future<Output = Result<Vec<u8>>>,
) -> Result<Arc<Vec<u8>>> {
    share(&INFLIGHT, key.clone(), || cached(&key), async {
        let bytes = Arc::new(fetch.await?);
        cache(key.clone(), bytes.clone());
        Ok(bytes)
    })
    .await
}

/// Share only overlapping work. Each caller chooses where completed results live.
pub(crate) async fn share<K: Clone + Eq + std::hash::Hash, T: Clone>(
    downloads: &Downloads<K, T>,
    key: K,
    lookup: impl Fn() -> Option<T>,
    fetch: impl Future<Output = Result<T>>,
) -> Result<T> {
    let inflight = downloads.get_or_init(StdMutex::default);
    let sender = loop {
        let mut waiter = {
            let mut map = inflight.lock().unwrap_or_else(PoisonError::into_inner);
            // Check while electing, so a download cannot finish between the
            // cache miss and the next request for the same key.
            if let Some(bytes) = lookup() {
                return Ok(bytes);
            }
            if let Some(rx) = map.get(&key) {
                rx.clone()
            } else {
                let (tx, rx) = watch::channel(None);
                map.insert(key.clone(), rx);
                break tx;
            }
        };
        let _ = waiter.wait_for(Option::is_some).await;
        if let Some(result) = waiter.borrow().clone() {
            return result.map_err(anyhow::Error::msg);
        }
    };

    // Remove the entry before closing the channel, including on cancellation.
    struct Leader<'a, K: Eq + std::hash::Hash, T>(&'a Downloads<K, T>, K);
    impl<K: Eq + std::hash::Hash, T> Drop for Leader<'_, K, T> {
        fn drop(&mut self) {
            self.0
                .get()
                .expect("leader registered")
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(&self.1);
        }
    }
    let leader = Leader(downloads, key);
    let fetched = fetch.await;
    drop(leader);
    let _ = sender.send(Some(fetched.as_ref().cloned().map_err(ToString::to_string)));
    fetched
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn concurrent_downloads_share_success_or_failure() {
        for success in [false, true] {
            let key = format!("test-shared-{success}");
            let leader = shared_download(key.clone(), async move {
                tokio::task::yield_now().await;
                if success {
                    Ok(vec![42])
                } else {
                    bail!("no image")
                }
            });
            let waiter = shared_download(key, async { panic!("second download") });
            let (a, b) = tokio::join!(biased; leader, waiter);
            if success {
                assert!(Arc::ptr_eq(&a.unwrap(), &b.unwrap()));
            } else {
                assert_eq!(a.unwrap_err().to_string(), "no image");
                assert_eq!(b.unwrap_err().to_string(), "no image");
            }
        }
    }

    #[tokio::test]
    async fn a_waiter_takes_over_a_cancelled_download() {
        let key = "test-cancelled";
        let mut leader = Box::pin(shared_download(key.into(), std::future::pending()));
        let mut waiter = Box::pin(shared_download(key.into(), async { Ok(vec![42]) }));
        assert!(futures_util::poll!(&mut leader).is_pending());
        assert!(futures_util::poll!(&mut waiter).is_pending());
        drop(leader);
        assert_eq!(waiter.await.unwrap().as_slice(), [42]);
    }

    #[test]
    fn lru_is_bounded_and_evicts_oldest_access() {
        let mut lru = ByteLru::new(CACHE_LIMIT, CACHE_ENTRIES);
        lru.insert("a".into(), Arc::new(vec![0; CACHE_LIMIT / 2]));
        lru.insert("b".into(), Arc::new(vec![0; CACHE_LIMIT / 2]));
        assert!(lru.get("a").is_some());
        lru.insert("c".into(), Arc::new(vec![0; CACHE_LIMIT / 2]));
        assert!(lru.get("b").is_none());
        assert!(lru.get("a").is_some());
        assert!(lru.get("c").is_some());
        assert!(lru.bytes() <= CACHE_LIMIT);
    }
    #[test]
    fn large_buffers_and_tiny_files_cannot_fill_the_cache_unboundedly() {
        let mut lru = ByteLru::new(CACHE_LIMIT, CACHE_ENTRIES);
        lru.insert(
            "large".into(),
            Arc::new(Vec::with_capacity(CACHE_LIMIT + 1)),
        );
        assert!(lru.get("large").is_none());
        for i in 0..=CACHE_ENTRIES {
            lru.insert(i.to_string(), Arc::new(Vec::new()));
        }
        assert_eq!(lru.len(), CACHE_ENTRIES);
        assert!(lru.get("0").is_none());
        assert!(lru.get(&CACHE_ENTRIES.to_string()).is_some());
    }
    #[test]
    fn what_nobody_used_for_a_while_goes() {
        let mut lru = ByteLru::new(100, 4).largest(50);
        lru.insert("old".into(), Arc::new(vec![1; 40]));
        lru.insert("used".into(), Arc::new(vec![2; 40]));
        lru.insert("too large".into(), Arc::new(vec![3; 60]));
        assert_eq!(lru.len(), 2);
        let limit = Instant::now();
        std::thread::sleep(Duration::from_millis(2));
        assert!(lru.get("used").is_some());
        lru.drop_unused_since(limit);
        assert!(lru.get("old").is_none());
        assert_eq!((lru.len(), lru.bytes()), (1, 40));
        std::thread::sleep(Duration::from_millis(2));
        lru.drop_unused_since(Instant::now());
        assert_eq!((lru.len(), lru.bytes()), (0, 0));
        // Its limits stay, and it can be used again.
        lru.insert("too large".into(), Arc::new(vec![3; 60]));
        lru.insert("new".into(), Arc::new(vec![3; 10]));
        assert_eq!(lru.len(), 1);
    }

    #[test]
    fn overwriting_an_entry_updates_bytes_and_recency() {
        let mut lru = ByteLru::new(100, 4);
        lru.insert("a".into(), Arc::new(vec![1; 40]));
        lru.insert("b".into(), Arc::new(vec![2; 40]));
        lru.insert("a".into(), Arc::new(vec![3; 50]));
        assert_eq!(lru.bytes(), 90);
        // "b" is now oldest and gets evicted when "c" arrives.
        lru.insert("c".into(), Arc::new(vec![4; 40]));
        assert!(lru.get("b").is_none());
        assert_eq!(
            lru.get("a").as_deref().map(Vec::as_slice),
            Some(&[3; 50][..])
        );
        assert_eq!(lru.len(), 2);
        assert_eq!(lru.bytes(), 90);
    }

    #[test]
    fn mxc_validation_rejects_non_mxc() {
        assert!(validate_mxc("https://example.org/a").is_err());
    }
    #[test]
    fn names_of_our_own_cannot_come_from_outside() {
        for server in [WEB_PICTURE_SERVER, ENCRYPTED_MEDIA_SERVER] {
            let uri = format!("mxc://{server}/abc");
            assert!(validate_mxc(&uri).is_err());
            assert!(validate_encrypted_url(&uri).is_err());
        }
        assert!(validate_mxc("mxc://example.org/abc").is_ok());
        assert!(validate_encrypted_url("mxc://example.org/abc").is_ok());
        // Our own echo of an attachment that is not uploaded yet is plain.
        let local = "mxc://send-queue.localhost/abc";
        assert!(validate_mxc(local).is_ok());
        assert!(validate_encrypted_url(local).is_err());
    }

    /// The server plants its own picture under the URL of an encrypted one,
    /// with a plain message, before the encrypted one is shown.
    #[cfg(not(target_family = "wasm"))]
    #[tokio::test]
    async fn the_store_does_not_answer_for_an_encrypted_file() {
        use matrix_sdk::test_utils::mocks::MatrixMockServer;
        use sha2::{Digest as _, Sha256};

        let url = "mxc://example.org/secret";
        let (key, iv) = (
            "aWF6-32KGYaC3A_FEUCk1Bt0JA37zP0wrStgmdCaW-0",
            "w+sE15fzSc0AAAAAAAAAAA",
        );
        let source = |hash: &str| -> MediaSource {
            serde_json::from_value(serde_json::json!({ "file": {
                "url": url,
                "key": { "kty": "oct", "key_ops": ["encrypt", "decrypt"],
                         "alg": "A256CTR", "k": key, "ext": true },
                "iv": iv,
                "hashes": { "sha256": hash },
                "v": "v2"
            }}))
            .expect("valid encrypted source")
        };
        // CTR: the same step encrypts and decrypts, whatever the hash.
        let any = "fdSLu/YkRx3Wyh3KQabP3rd6+SFiKg5lsJZQHtkSAYA";
        let MediaSource::Encrypted(file) = source(any) else {
            unreachable!()
        };
        let mut ciphertext = b"Alice's picture".to_vec();
        crate::media_stream::Cipher::of(&file)
            .unwrap()
            .0
            .apply(0, &mut ciphertext);
        let hash =
            matrix_sdk::ruma::serde::Base64::<matrix_sdk::ruma::serde::base64::Standard>::new(
                Sha256::digest(&ciphertext).to_vec(),
            )
            .encode();

        let server = MatrixMockServer::new().await;
        let client = server.client_builder().build().await;
        client
            .set_media_fetcher(crate::media_fetch::CappedMediaFetcher::shared())
            .await;
        server
            .mock_authed_media_download()
            .ok_bytes(ciphertext)
            .expect(1)
            .mount()
            .await;

        let plain = MediaRequestParameters {
            source: MediaSource::Plain(url.into()),
            format: MediaFormat::File,
        };
        client
            .media_store()
            .lock()
            .await
            .unwrap()
            .add_media_content(
                &plain,
                b"the server's".to_vec(),
                IgnoreMediaRetentionPolicy::No,
            )
            .await
            .unwrap();

        let encrypted = MediaRequestParameters {
            source: source(&hash),
            format: MediaFormat::File,
        };
        // Downloaded once, then read from our own place in the store.
        for _ in 0..2 {
            let bytes = media_content(&client, &encrypted).await.unwrap();
            assert_eq!(bytes, b"Alice's picture");
        }
        // And what it decrypted to is not what the plain URL gives.
        let bytes = media_content(&client, &plain).await.unwrap();
        assert_eq!(bytes, b"the server's");
    }

    #[test]
    fn thumbnail_sizes_round_up_to_buckets() {
        assert_eq!(rounded_thumbnail_size(33), 64);
        assert_eq!(rounded_thumbnail_size(100), 128);
    }
}
