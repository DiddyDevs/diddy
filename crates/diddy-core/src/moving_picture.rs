//! The original of a profile picture, if it moves.
//!
//! Servers scale pictures down, and what comes back stands still on many of them: Conduit and its
//! descendants and Synapse before 1.167 answer `animated=true` with a PNG of the first frame. So
//! whether a picture moves is only known from its file. Of a still one no more is read than says
//! so, and that is remembered in the media store: what an `mxc://` address names never changes.

use std::sync::{Arc, LazyLock, OnceLock};

use anyhow::{Context as _, Result, bail};
use matrix_sdk::Client;
use matrix_sdk::media::{MediaFormat, MediaRequestParameters};
use matrix_sdk::ruma::events::room::MediaSource;
use sha2::{Digest as _, Sha256};
use tokio::sync::watch;

use crate::image_limits;
use crate::media::{STILL_PICTURE_SERVER, stored, validate_mxc};
use crate::media_fetch;
use crate::service::{Core, CoreFuture};
use crate::slots::{Order, Place, Slots};

/// Bigger originals stand still.
pub const MAX_BYTES: u64 = 8 * 1024 * 1024;

/// So that they do not hold up the pictures of messages.
static PARALLEL: LazyLock<Slots> = LazyLock::new(|| Slots::new(2, Order::NewestFirst));

/// Whether the start of a file is enough to say that the picture does not move.
fn stands_still(head: &[u8]) -> bool {
    if head.len() < 32 {
        return false;
    }
    if head.starts_with(b"GIF8") {
        return false;
    }
    if head.starts_with(b"RIFF") && &head[8..12] == b"WEBP" {
        // Only the extended format has the flag for an animation.
        return !(&head[12..16] == b"VP8X" && head[20] & 0b10 != 0);
    }
    if let Some(chunks) = head.strip_prefix(b"\x89PNG\r\n\x1a\n") {
        return png_stands_still(chunks);
    }
    true
}

/// An animated PNG says so before its first pixels.
fn png_stands_still(mut chunks: &[u8]) -> bool {
    while let [a, b, c, d, kind @ ..] = chunks
        && kind.len() >= 4
    {
        match &kind[..4] {
            b"acTL" => return false,
            b"IDAT" | b"IEND" => return true,
            _ => {}
        }
        let data = u32::from_be_bytes([*a, *b, *c, *d]) as usize;
        // Length, kind and checksum around the data.
        match data.checked_add(12).and_then(|size| chunks.get(size..)) {
            Some(next) => chunks = next,
            None => return false,
        }
    }
    false
}

/// Whether the whole file has more than one frame.
fn moves(bytes: &[u8]) -> bool {
    !stands_still(bytes) && image_limits::measure(bytes).is_some_and(|measure| measure.frames > 1)
}

/// The place in the store that says that `uri` stands still.
fn still_mark(uri: &str) -> MediaRequestParameters {
    let id = hex::encode(Sha256::digest(uri));
    MediaRequestParameters {
        source: MediaSource::Plain(format!("mxc://{STILL_PICTURE_SERVER}/{id}").into()),
        format: MediaFormat::File,
    }
}

async fn from_store(client: &Client, request: &MediaRequestParameters) -> Option<Vec<u8>> {
    let store = client.media_store().lock().await.ok()?;
    store.get_media_content(request).await.ok().flatten()
}

/// The file, or `None` as soon as it is known to stand still or to be too big.
async fn download(
    client: &Client,
    uri: &str,
    mut connected: Option<watch::Receiver<()>>,
) -> Result<Option<Vec<u8>>> {
    let authenticated = media_fetch::uses_authenticated_media(client).await?;
    let url = media_fetch::media_url(&client.homeserver(), uri, authenticated, None)?;
    let mut retried = false;
    let place = Place::take();
    loop {
        let permit = PARALLEL.acquire_at(place).await?;
        let attempt = async {
            media_fetch::mark_unchanged(&mut connected);
            let response = media_fetch::get_media_attempt(
                client,
                &url,
                authenticated,
                media_fetch::HEADER_TIMEOUT,
                &mut connected,
            )
            .await?;
            if response
                .content_length()
                .is_some_and(|size| size > MAX_BYTES)
            {
                return Ok(None);
            }
            let mut bytes = Vec::new();
            let mut still = false;
            let read = media_fetch::read_capped_attempt(
                response,
                u64::MAX,
                media_fetch::STALL,
                &mut connected,
                |chunk| {
                    bytes.extend_from_slice(chunk);
                    still = bytes.len() as u64 > MAX_BYTES || stands_still(&bytes);
                    if still {
                        bail!("no more of it is needed");
                    }
                    Ok(())
                },
            )
            .await;
            if still {
                return Ok(None);
            }
            read?;
            Ok(moves(&bytes).then_some(bytes))
        }
        .await;
        drop(permit);
        match attempt {
            Ok(result) => return Ok(result),
            Err(media_fetch::AttemptError::Reconnected) if !retried => {
                retried = true;
                continue;
            }
            Err(media_fetch::AttemptError::Reconnected) => {
                bail!("the connection changed while downloading");
            }
            Err(media_fetch::AttemptError::Failed(err)) => return Err(err),
        }
    }
}

type Original = Option<Arc<Vec<u8>>>;
type Originals = crate::media::Downloads<(String, String), Original>;
static ORIGINALS: Originals = OnceLock::new();

/// Different thumbnail sizes need the same original. Leave completed files
/// and still marks in the account's media store, subject to its eviction.
async fn shared_original(
    originals: &Originals,
    account: String,
    uri: &str,
    fetch: impl Future<Output = Result<Original>>,
) -> Result<Original> {
    let key = (account, uri.to_owned());
    crate::media::share(originals, key, || None, fetch).await
}

impl Core {
    /// The file of the picture at `mxc_uri` if it moves, `None` if it stands still.
    pub fn fetch_moving_original(&self, mxc_uri: String) -> CoreFuture<Option<Arc<Vec<u8>>>> {
        let core = self.clone();
        self.run(async move {
            let uri = validate_mxc(&mxc_uri)?;
            shared_original(&ORIGINALS, core.account_id(), &mxc_uri, async {
                let client = core.client().await?;
                let mark = still_mark(&mxc_uri);
                if from_store(&client, &mark).await.is_some() {
                    return Ok(None);
                }
                let file = MediaRequestParameters {
                    source: MediaSource::Plain(uri),
                    format: MediaFormat::File,
                };
                // Somebody may have looked at it in full size.
                let kept = from_store(&client, &file).await;
                let known = kept.is_some();
                let bytes = match kept {
                    Some(bytes) => {
                        Some(bytes).filter(|bytes| bytes.len() as u64 <= MAX_BYTES && moves(bytes))
                    }
                    None => download(&client, &mxc_uri, Some(core.subscribe_connected()))
                        .await
                        .context("the original of a profile picture")?,
                };
                match bytes {
                    Some(bytes) if known => Ok(Some(Arc::new(bytes))),
                    Some(bytes) => stored(Some(&client), &file, async { Ok(bytes) })
                        .await
                        .map(|bytes| Some(Arc::new(bytes))),
                    None => {
                        stored(Some(&client), &mark, async { Ok(vec![0]) }).await?;
                        Ok(None)
                    }
                }
            })
            .await
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::codecs::gif::GifEncoder;
    use image::{Frame, ImageFormat, RgbaImage};

    #[tokio::test]
    async fn concurrent_sizes_share_the_result_and_later_requests_consult_the_store_again() {
        let originals = Originals::new();
        let uri = "mxc://s/avatar";
        for result in [
            Err(anyhow::anyhow!("offline")),
            Ok(None),
            Ok(Some(Arc::new(vec![42]))),
        ] {
            let expected = result.as_ref().map_err(ToString::to_string).cloned();
            let first = shared_original(&originals, "a".into(), uri, async {
                tokio::task::yield_now().await;
                result
            });
            let second = shared_original(&originals, "a".into(), uri, async {
                panic!("second lookup")
            });
            let (a, b) = tokio::join!(biased; first, second);
            assert_eq!(a.as_ref().map_err(ToString::to_string).cloned(), expected);
            match (a, b) {
                (Ok(Some(a)), Ok(Some(b))) => assert!(Arc::ptr_eq(&a, &b)),
                (Ok(None), Ok(None)) => {}
                (Err(a), Err(b)) => assert_eq!(a.to_string(), b.to_string()),
                _ => panic!("different results"),
            }
        }
        let fresh = shared_original(&originals, "a".into(), uri, async { Ok(None) }).await;
        assert!(fresh.unwrap().is_none());
    }

    fn still(format: ImageFormat) -> Vec<u8> {
        let mut out = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(image::RgbImage::new(8, 8))
            .write_to(&mut out, format)
            .expect("encode");
        out.into_inner()
    }

    fn gif(frames: usize) -> Vec<u8> {
        let mut out = Vec::new();
        GifEncoder::new(&mut out)
            .encode_frames((0..frames).map(|_| Frame::new(RgbaImage::new(8, 8))))
            .expect("encode");
        out
    }

    fn webp(kind: &[u8; 4], flags: u8) -> Vec<u8> {
        let mut out = b"RIFF\0\0\0\0WEBP".to_vec();
        out.extend_from_slice(kind);
        out.extend_from_slice(&[10, 0, 0, 0, flags]);
        out.resize(40, 0);
        out
    }

    /// The start of a PNG with these chunks before its pixels.
    fn png(before: &[(&[u8; 4], usize)]) -> Vec<u8> {
        let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
        for (kind, size) in before.iter().chain(&[(b"IDAT", 40)]) {
            out.extend_from_slice(&(*size as u32).to_be_bytes());
            out.extend_from_slice(*kind);
            out.resize(out.len() + size + 4, 0);
        }
        out
    }

    #[test]
    fn a_still_picture_is_known_by_its_start() {
        for format in [ImageFormat::Png, ImageFormat::Jpeg] {
            let bytes = still(format);
            assert!(stands_still(&bytes[..bytes.len().min(100)]), "{format:?}");
        }
        assert!(stands_still(&webp(b"VP8 ", 0)));
        assert!(stands_still(&webp(b"VP8L", 0b10)));
        assert!(stands_still(&webp(b"VP8X", 0b1_0000)));
        assert!(stands_still(&[b'?'; 32]), "nothing that we can play");
    }

    #[test]
    fn what_may_move_is_read_on() {
        assert!(!stands_still(&webp(b"VP8X", 0b1_0010)));
        assert!(!stands_still(&png(&[(b"IHDR", 13), (b"acTL", 8)])));
        assert!(stands_still(&png(&[(b"IHDR", 13), (b"iCCP", 500)])));
        // The answer is not there yet.
        let long = png(&[(b"IHDR", 13), (b"iCCP", 500)]);
        for end in [0, 7, 31, 40, 300, 520] {
            assert!(!stands_still(&long[..end]), "{end}");
        }
        assert!(!stands_still(&gif(1)[..33]));
    }

    #[test]
    fn a_gif_moves_from_its_second_frame_on() {
        assert!(!moves(&gif(1)));
        assert!(moves(&gif(2)));
        assert!(!moves(&still(ImageFormat::Png)));
    }

    #[test]
    fn a_mark_is_not_the_picture_and_nobody_else_can_name_it() {
        let name = |uri: &str| match still_mark(uri).source {
            MediaSource::Plain(uri) => uri.to_string(),
            MediaSource::Encrypted(_) => panic!("a plain source"),
        };
        let mark = name("mxc://example.org/a");
        assert_ne!(mark, name("mxc://example.org/b"));
        assert!(validate_mxc(&mark).is_err());
    }
}

#[cfg(test)]
mod spec;
