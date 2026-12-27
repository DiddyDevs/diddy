//! Authenticated Matrix media requests and a bounded process-wide byte cache.
use crate::media_writes::{File, Offer, Writes};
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
type InflightResult = Option<std::result::Result<Arc<Vec<u8>>, String>>;
static INFLIGHT: OnceLock<StdMutex<HashMap<String, watch::Receiver<InflightResult>>>> =
    OnceLock::new();

struct Entry {
    key: String,
    value: Arc<Vec<u8>>,
    used: Instant,
    prev: Option<usize>,
    next: Option<usize>,
}

/// O(1) bounded LRU byte cache backed by an indexed doubly-linked slab.
pub(crate) struct ByteLru {
    index: HashMap<String, usize>,
    nodes: Vec<Option<Entry>>,
    free: Vec<usize>,
    head: Option<usize>,
    tail: Option<usize>,
    bytes: usize,
    max_bytes: usize,
    max_entries: usize,
    /// The largest value that is kept.
    max_value: usize,
}

impl ByteLru {
    pub(crate) fn new(max_bytes: usize, max_entries: usize) -> Self {
        Self {
            index: HashMap::new(),
            nodes: Vec::new(),
            free: Vec::new(),
            head: None,
            tail: None,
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

    pub(crate) fn len(&self) -> usize {
        self.index.len()
    }

    pub(crate) fn bytes(&self) -> usize {
        self.bytes
    }

    pub(crate) fn get(&mut self, key: &str) -> Option<Arc<Vec<u8>>> {
        let id = *self.index.get(key)?;
        self.move_to_tail(id);
        self.nodes[id].as_mut().map(|node| {
            node.used = Instant::now();
            node.value.clone()
        })
    }

    /// Drops what was not used since `limit`. The oldest are at the head.
    fn drop_unused_since(&mut self, limit: Instant) {
        while let Some(oldest) = self.head
            && self.nodes[oldest]
                .as_ref()
                .is_some_and(|node| node.used <= limit)
        {
            if let Some(entry) = self.remove_node(oldest) {
                self.index.remove(&entry.key);
            }
        }
        if self.index.is_empty() {
            // Also the slab and the index themselves.
            *self = Self::new(self.max_bytes, self.max_entries).largest(self.max_value);
        }
    }

    pub(crate) fn insert(&mut self, key: String, value: Arc<Vec<u8>>) {
        if let Some(id) = self.index.remove(&key) {
            self.remove_node(id);
        }
        let size = value.capacity();
        if size > self.max_value || self.max_entries == 0 {
            return;
        }
        while self.index.len() >= self.max_entries || self.bytes + size > self.max_bytes {
            let Some(oldest) = self.head else {
                break;
            };
            if let Some(entry) = self.remove_node(oldest) {
                self.index.remove(&entry.key);
            }
        }
        let id = if let Some(slot) = self.free.pop() {
            self.nodes[slot] = Some(Entry {
                key: key.clone(),
                value,
                used: Instant::now(),
                prev: self.tail,
                next: None,
            });
            slot
        } else {
            let slot = self.nodes.len();
            self.nodes.push(Some(Entry {
                key: key.clone(),
                value,
                used: Instant::now(),
                prev: self.tail,
                next: None,
            }));
            slot
        };
        if let Some(tail) = self.tail {
            if let Some(node) = self.nodes[tail].as_mut() {
                node.next = Some(id);
            }
        } else {
            self.head = Some(id);
        }
        self.tail = Some(id);
        self.bytes += size;
        self.index.insert(key, id);
    }

    fn move_to_tail(&mut self, id: usize) {
        if self.tail == Some(id) {
            return;
        }
        let (prev, next) = match self.nodes[id].as_ref() {
            Some(node) => (node.prev, node.next),
            None => return,
        };
        match prev {
            Some(prev_id) => {
                if let Some(node) = self.nodes[prev_id].as_mut() {
                    node.next = next;
                }
            }
            None => self.head = next,
        }
        if let Some(next_id) = next
            && let Some(node) = self.nodes[next_id].as_mut()
        {
            node.prev = prev;
        }
        let old_tail = self.tail;
        if let Some(tail_id) = old_tail
            && let Some(node) = self.nodes[tail_id].as_mut()
        {
            node.next = Some(id);
        } else {
            self.head = Some(id);
        }
        if let Some(node) = self.nodes[id].as_mut() {
            node.prev = old_tail;
            node.next = None;
        }
        self.tail = Some(id);
    }

    fn remove_node(&mut self, id: usize) -> Option<Entry> {
        let entry = self.nodes[id].take()?;
        self.bytes -= entry.value.capacity();
        match entry.prev {
            Some(prev_id) => {
                if let Some(node) = self.nodes[prev_id].as_mut() {
                    node.next = entry.next;
                }
            }
            None => self.head = entry.next,
        }
        match entry.next {
            Some(next_id) => {
                if let Some(node) = self.nodes[next_id].as_mut() {
                    node.prev = entry.prev;
                }
            }
            None => self.tail = entry.prev,
        }
        self.free.push(id);
        Some(entry)
    }
}

fn media_cache() -> &'static StdMutex<ByteLru> {
    CACHE.get_or_init(|| {
        StdMutex::new(ByteLru::new(CACHE_LIMIT, CACHE_ENTRIES).largest(CACHE_LARGEST))
    })
}

pub(crate) fn cached(key: &str) -> Option<Arc<Vec<u8>>> {
    media_cache()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(key)
}

/// Keeps `bytes` for a while. Call within the runtime: a task drops what is not
/// used any more, and ends with the last entry.
pub(crate) fn cache(key: String, bytes: Arc<Vec<u8>>) {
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

/// Downloaded files that wait to be written take no more memory than this;
/// beyond it a download waits for the disk.
const MAX_UNWRITTEN_BYTES: usize = 32 * 1024 * 1024;

/// The media store of one session. What goes in is there at once and written
/// behind that, see [`crate::media_writes`].
#[derive(Clone)]
pub(crate) struct MediaStore {
    client: Client,
    writes: watch::Sender<Writes>,
}

impl MediaStore {
    pub(crate) fn new(client: Client) -> Self {
        Self {
            client,
            writes: watch::Sender::new(Writes::new(MAX_UNWRITTEN_BYTES)),
        }
    }

    pub(crate) fn client(&self) -> &Client {
        &self.client
    }

    /// The bytes of `request`, if they are here.
    pub(crate) async fn get(&self, request: &MediaRequestParameters) -> Option<Arc<Vec<u8>>> {
        // First what waits: it leaves there only once it is in the store.
        let waiting = self.writes.borrow().find(request);
        if waiting.is_some() {
            return waiting;
        }
        let store = self.client.media_store().lock().await.ok()?;
        let bytes = store.get_media_content(request).await.ok().flatten();
        bytes.map(Arc::new)
    }

    /// Keeps the `bytes` of `request` for the next time. Call within the
    /// runtime: a task writes them.
    pub(crate) async fn keep(&self, request: &MediaRequestParameters, bytes: &Arc<Vec<u8>>) {
        if bytes.len() > MAX_STORED_MEDIA_BYTES {
            return;
        }
        let file = File::new(request, bytes.clone());
        loop {
            let mut offer = Offer::Refused;
            self.writes
                .send_modify(|writes| offer = writes.offer(&file));
            match offer {
                Offer::Write => {
                    crate::tasks::spawn(self.clone().write(file));
                    return;
                }
                Offer::Queued | Offer::Refused => return,
                Offer::Full => {
                    let mut changes = self.writes.subscribe();
                    let _ = changes.wait_for(|writes| writes.has_room(&file)).await;
                }
            }
        }
    }

    /// Writes `first` and then what waits. One after the other, so that whoever
    /// looks something up in the meantime waits for one file at most.
    async fn write(self, first: File) {
        let mut next = Some(first);
        while let Some(file) = next.take() {
            let client = self.client.clone();
            // In a task of its own: if it panics, the others are still written.
            let written = crate::tasks::spawn(async move { write_file(&client, &file).await })
                .await
                .map_err(crate::tasks::error)
                .and_then(|result| result);
            if let Err(err) = written {
                tracing::debug!("a file could not be stored: {err:#}");
            }
            self.writes.send_modify(|writes| next = writes.written());
        }
    }

    /// For the end of the session: gives up what waits, which can be downloaded
    /// again, and returns once nothing is being written. Nothing is kept after
    /// this.
    pub(crate) async fn close(&self) {
        self.writes.send_modify(Writes::close);
        let mut changes = self.writes.subscribe();
        let _ = changes.wait_for(Writes::is_idle).await;
    }
}

async fn write_file(client: &Client, file: &File) -> Result<()> {
    let store = client
        .media_store()
        .lock()
        .await
        .map_err(crate::tasks::error)?;
    store
        .add_media_content(
            &file.request,
            file.bytes.to_vec(),
            IgnoreMediaRetentionPolicy::No,
        )
        .await
        .map_err(crate::tasks::error)
}

/// The bytes of `request` in the account's media store, or what `fetch` gets,
/// which is then stored there.
pub(crate) async fn stored(
    store: Option<&MediaStore>,
    request: &MediaRequestParameters,
    fetch: impl Future<Output = Result<Vec<u8>>>,
) -> Result<Arc<Vec<u8>>> {
    if let Some(store) = store
        && let Some(bytes) = store.get(request).await
    {
        return Ok(bytes);
    }
    let bytes = Arc::new(fetch.await?);
    if let Some(store) = store {
        store.keep(request, &bytes).await;
    }
    Ok(bytes)
}

/// Downloads `request`, or takes it from the media store.
///
/// That store knows a file by its URL alone and answers before the file is
/// decrypted and its hash checked. So an encrypted file never goes in or comes
/// out under its URL, where a plain message could have put anything: it is
/// kept under a name that covers its key, IV and hash.
async fn media_content(
    store: &MediaStore,
    request: &MediaRequestParameters,
) -> Result<Arc<Vec<u8>>> {
    let download = async {
        store
            .client()
            .media()
            // Our own store is asked before and filled after this.
            .get_media_content(request, false)
            .await
            .map_err(crate::tasks::error)
    };
    let name = match &request.source {
        // Not uploaded yet: the SDK reads it from the store, where it has to
        // stay just as the send queue has put it.
        MediaSource::Plain(uri) if server_of(uri.as_str()) == Some(LOCAL_SERVER) => {
            return download.await.map(Arc::new);
        }
        MediaSource::Plain(_) => request.clone(),
        MediaSource::Encrypted(_) => MediaRequestParameters {
            source: MediaSource::Plain(crate::media_stream::source_name(&request.source)?.into()),
            format: MediaFormat::File,
        },
    };
    stored(Some(store), &name, download).await
}

impl Core {
    /// Fetches a cropped thumbnail with authenticated access and cache deduplication.
    pub fn fetch_thumbnail(
        &self,
        mxc_uri: String,
        width: u32,
        height: u32,
    ) -> CoreFuture<Arc<Vec<u8>>> {
        let width = rounded_thumbnail_size(width);
        let height = rounded_thumbnail_size(height);
        self.fetch_cached(
            mxc_uri,
            format!("thumb:{width}x{height}"),
            MediaFormat::Thumbnail(MediaThumbnailSettings::with_method(
                Method::Crop,
                UInt::new(u64::from(width)).unwrap_or(UInt::MAX),
                UInt::new(u64::from(height)).unwrap_or(UInt::MAX),
            )),
        )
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
        let width = rounded_thumbnail_size(width);
        let height = rounded_thumbnail_size(height);
        let mut settings = MediaThumbnailSettings::with_method(
            Method::Crop,
            UInt::new(u64::from(width)).unwrap_or(UInt::MAX),
            UInt::new(u64::from(height)).unwrap_or(UInt::MAX),
        );
        settings.animated = true;
        self.fetch_cached(
            mxc_uri,
            format!("thumb:{width}x{height}:animated"),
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
        if let Some(bytes) = cached(&scoped_key) {
            return Ok(bytes);
        }

        let inflight = INFLIGHT.get_or_init(|| StdMutex::new(HashMap::new()));
        let sender = loop {
            if let Some(bytes) = cached(&scoped_key) {
                return Ok(bytes);
            }
            let waiter = {
                let mut map = inflight
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if let Some(rx) = map.get(&scoped_key) {
                    Some(rx.clone())
                } else {
                    let (tx, rx) = watch::channel(None);
                    map.insert(scoped_key.clone(), rx);
                    break tx;
                }
            };
            if let Some(mut rx) = waiter {
                let _ = rx.wait_for(Option::is_some).await;
                if let Some(result) = rx.borrow().clone() {
                    return result.map_err(|msg| anyhow::anyhow!(msg));
                }
                // The leader was cancelled before sending; retry election.
            }
        };

        struct Cleanup<'a> {
            inflight: &'a StdMutex<HashMap<String, watch::Receiver<InflightResult>>>,
            key: Option<String>,
        }
        impl Drop for Cleanup<'_> {
            fn drop(&mut self) {
                if let Some(key) = self.key.take() {
                    self.inflight
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .remove(&key);
                }
            }
        }
        let mut cleanup = Cleanup {
            inflight,
            key: Some(scoped_key.clone()),
        };

        let request = MediaRequestParameters { source, format };
        let fetched = match self.media_store().await {
            Ok(store) => media_content(&store, &request).await,
            Err(err) => Err(err),
        };

        if let Ok(bytes) = &fetched {
            cache(scoped_key.clone(), bytes.clone());
        }
        // Remove the registry entry before notifying waiters; `Cleanup::drop`
        // guarantees removal even if this task is cancelled mid-download.
        if let Some(key) = cleanup.key.take() {
            inflight
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&key);
        }
        let shared = match &fetched {
            Ok(bytes) => Ok(bytes.clone()),
            Err(err) => Err(err.to_string()),
        };
        let _ = sender.send(Some(shared));
        fetched
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
        let store = MediaStore::new(client);
        // Downloaded once, then found on its way to the store, then read from
        // our own place there.
        for written in [false, false, true] {
            if written {
                all_written(&store).await;
            }
            let bytes = media_content(&store, &encrypted).await.unwrap();
            assert_eq!(*bytes, b"Alice's picture");
        }
        // And what it decrypted to is not what the plain URL gives.
        let bytes = media_content(&store, &plain).await.unwrap();
        assert_eq!(*bytes, b"the server's");
    }

    #[cfg(not(target_family = "wasm"))]
    fn plain(uri: &str) -> MediaRequestParameters {
        MediaRequestParameters {
            source: MediaSource::Plain(uri.into()),
            format: MediaFormat::File,
        }
    }

    #[cfg(not(target_family = "wasm"))]
    async fn all_written(store: &MediaStore) {
        let mut changes = store.writes.subscribe();
        changes.wait_for(Writes::is_idle).await.unwrap();
    }

    /// What is in the store itself.
    #[cfg(not(target_family = "wasm"))]
    async fn on_disk(store: &MediaStore, request: &MediaRequestParameters) -> Option<Vec<u8>> {
        let store = store.client.media_store().lock().await.unwrap();
        store.get_media_content(request).await.unwrap()
    }

    /// The tests run in one thread, so the task that writes starts at the first
    /// pause after the bytes came back.
    #[cfg(not(target_family = "wasm"))]
    #[tokio::test]
    async fn a_download_does_not_wait_for_the_disk() {
        use matrix_sdk::test_utils::mocks::MatrixMockServer;

        let server = MatrixMockServer::new().await;
        let store = MediaStore::new(server.client_builder().build().await);
        let picture = plain("mxc://example.org/picture");
        let bytes = stored(Some(&store), &picture, async { Ok(b"picture".to_vec()) });
        assert_eq!(*bytes.await.unwrap(), b"picture");
        assert!(!store.writes.borrow().is_idle());
        // Nobody downloads it again, neither now nor later.
        for _ in 0..2 {
            let again = stored(Some(&store), &picture, async {
                Err(anyhow::anyhow!("downloaded again"))
            });
            assert_eq!(*again.await.unwrap(), b"picture");
            all_written(&store).await;
        }
        assert_eq!(on_disk(&store, &picture).await, Some(b"picture".to_vec()));
    }

    #[cfg(not(target_family = "wasm"))]
    #[tokio::test]
    async fn nothing_is_written_after_the_session() {
        use matrix_sdk::test_utils::mocks::MatrixMockServer;

        let server = MatrixMockServer::new().await;
        let store = MediaStore::new(server.client_builder().build().await);
        let [first, second, late] =
            ["first", "second", "late"].map(|id| plain(&format!("mxc://example.org/{id}")));
        store.keep(&first, &Arc::new(b"first".to_vec())).await;
        store.keep(&second, &Arc::new(b"second".to_vec())).await;
        store.close().await;
        // A download that was under way.
        let bytes = stored(Some(&store), &late, async { Ok(b"late".to_vec()) });
        assert_eq!(*bytes.await.unwrap(), b"late");
        assert!(store.writes.borrow().is_idle());
        assert_eq!(on_disk(&store, &first).await, Some(b"first".to_vec()));
        assert_eq!(on_disk(&store, &second).await, None);
        assert_eq!(on_disk(&store, &late).await, None);
    }

    /// Written again, it could be cleaned up before it is uploaded.
    #[cfg(not(target_family = "wasm"))]
    #[tokio::test]
    async fn a_file_that_is_not_uploaded_yet_stays_as_it_is() {
        use matrix_sdk::test_utils::mocks::MatrixMockServer;

        let server = MatrixMockServer::new().await;
        let client = server.client_builder().build().await;
        let waiting = plain(&format!("mxc://{LOCAL_SERVER}/waiting"));
        client
            .media_store()
            .lock()
            .await
            .unwrap()
            .add_media_content(&waiting, b"photo".to_vec(), IgnoreMediaRetentionPolicy::Yes)
            .await
            .unwrap();
        let store = MediaStore::new(client);
        let bytes = media_content(&store, &waiting).await.unwrap();
        assert_eq!(*bytes, b"photo");
        let gone = plain(&format!("mxc://{LOCAL_SERVER}/gone"));
        assert!(media_content(&store, &gone).await.is_err());
        assert!(store.writes.borrow().is_idle());
    }

    #[test]
    fn thumbnail_sizes_round_up_to_buckets() {
        assert_eq!(rounded_thumbnail_size(33), 64);
        assert_eq!(rounded_thumbnail_size(100), 128);
    }
}
