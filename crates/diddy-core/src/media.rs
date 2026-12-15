//! Authenticated Matrix media requests and a bounded process-wide byte cache.
use crate::service::{Core, CoreFuture};
use anyhow::{Result, bail};
use matrix_sdk::{
    media::{MediaFormat, MediaRequestParameters, MediaThumbnailSettings},
    ruma::{
        OwnedMxcUri, UInt, api::client::media::get_content_thumbnail::v3::Method,
        events::room::MediaSource,
    },
};
use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, Mutex as StdMutex, OnceLock},
};
use tokio::sync::{Mutex, watch};

// The SDK already caches downloads on disk. Keep small, frequently reused
// files in RAM and let a large attachment go with its last reader.
const CACHE_LIMIT: usize = 4 * 1024 * 1024;
const CACHE_ENTRIES: usize = 512;
static CACHE: OnceLock<Mutex<Lru>> = OnceLock::new();
type InflightResult = Option<std::result::Result<Arc<Vec<u8>>, String>>;
static INFLIGHT: OnceLock<StdMutex<HashMap<String, watch::Receiver<InflightResult>>>> =
    OnceLock::new();
#[derive(Default)]
struct Lru {
    entries: VecDeque<(String, Arc<Vec<u8>>)>,
    bytes: usize,
}
impl Lru {
    fn get(&mut self, key: &str) -> Option<Arc<Vec<u8>>> {
        let index = self.entries.iter().position(|(k, _)| k == key)?;
        let entry = self.entries.remove(index)?;
        let value = entry.1.clone();
        self.entries.push_back(entry);
        Some(value)
    }
    fn insert(&mut self, key: String, value: Arc<Vec<u8>>) {
        if let Some(i) = self.entries.iter().position(|(k, _)| k == &key) {
            let (_, old) = self.entries.remove(i).expect("index exists");
            self.bytes -= old.capacity();
        }
        if value.capacity() > CACHE_LIMIT {
            return;
        }
        while self.entries.len() >= CACHE_ENTRIES || self.bytes + value.capacity() > CACHE_LIMIT {
            if let Some((_, old)) = self.entries.pop_front() {
                self.bytes -= old.capacity();
            } else {
                break;
            }
        }
        self.bytes += value.capacity();
        self.entries.push_back((key, value));
    }
}

/// Rounds requested dimensions up to stable sizes to improve media cache hits.
pub fn rounded_thumbnail_size(size: u32) -> u32 {
    [32, 64, 96, 128, 256]
        .into_iter()
        .find(|bucket| size <= *bucket)
        .unwrap_or(256)
}
pub(crate) fn validate_mxc(uri: &str) -> Result<OwnedMxcUri> {
    if !uri.starts_with("mxc://")
        || uri[6..].split('/').count() != 2
        || uri[6..].split('/').any(str::is_empty)
    {
        bail!("invalid MXC URI");
    }
    Ok(OwnedMxcUri::from(uri))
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
    /// (Matrix 1.11, `animated=true`), a still one from the others.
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
        let cache = CACHE.get_or_init(|| Mutex::new(Lru::default()));
        if let Some(bytes) = cache.lock().await.get(&scoped_key) {
            return Ok(bytes);
        }

        let inflight = INFLIGHT.get_or_init(|| StdMutex::new(HashMap::new()));
        let sender = loop {
            if let Some(bytes) = cache.lock().await.get(&scoped_key) {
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
        let fetched = match self.client().await {
            Ok(client) => client
                .media()
                .get_media_content(&request, true)
                .await
                .map(Arc::new)
                .map_err(anyhow::Error::from),
            Err(err) => Err(err),
        };

        if let Ok(bytes) = &fetched {
            cache.lock().await.insert(scoped_key.clone(), bytes.clone());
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
        let mut lru = Lru::default();
        lru.insert("a".into(), Arc::new(vec![0; CACHE_LIMIT / 2]));
        lru.insert("b".into(), Arc::new(vec![0; CACHE_LIMIT / 2]));
        assert!(lru.get("a").is_some());
        lru.insert("c".into(), Arc::new(vec![0; CACHE_LIMIT / 2]));
        assert!(lru.get("b").is_none());
        assert!(lru.bytes <= CACHE_LIMIT);
    }
    #[test]
    fn large_buffers_and_tiny_files_cannot_fill_the_cache_unboundedly() {
        let mut lru = Lru::default();
        lru.insert(
            "large".into(),
            Arc::new(Vec::with_capacity(CACHE_LIMIT + 1)),
        );
        assert!(lru.get("large").is_none());
        for i in 0..=CACHE_ENTRIES {
            lru.insert(i.to_string(), Arc::new(Vec::new()));
        }
        assert_eq!(lru.entries.len(), CACHE_ENTRIES);
        assert!(lru.get("0").is_none());
    }

    #[test]
    fn mxc_validation_rejects_non_mxc() {
        assert!(validate_mxc("https://example.org/a").is_err());
    }
    #[test]
    fn thumbnail_sizes_round_up_to_buckets() {
        assert_eq!(rounded_thumbnail_size(33), 64);
        assert_eq!(rounded_thumbnail_size(100), 128);
    }
}
