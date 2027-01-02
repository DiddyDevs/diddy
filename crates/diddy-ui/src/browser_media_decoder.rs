//! [`Decoder`] in a browser, where the app has one thread: the browser decodes still pictures in a
//! worker (`web/pictures.js`), so that drawing and typing go on meanwhile. What it cannot decode,
//! or not in the way the other systems show it ([`browser_size`]), the Rust decoder does in place.

use std::sync::{Arc, LazyLock};

use async_channel::{Receiver, Sender, bounded};
use gpui::AsyncApp;
use image::{Frame, RgbaImage};
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;
use web_sys::js_sys::{Promise, Uint8Array};

use crate::preview_shrink::{browser_size, browser_type, decode_with_size};

#[wasm_bindgen]
extern "C" {
    /// The BGRA pixels of the picture in `data`, which is `width` × `height` when upright, scaled
    /// to `to_width` × `to_height`.
    #[wasm_bindgen(catch, js_name = diddyDecodePicture)]
    fn page_decode(
        data: &[u8],
        mime: &str,
        width: u32,
        height: u32,
        to_width: u32,
        to_height: u32,
    ) -> Result<Promise, JsValue>;
}

/// Pictures decoded at once: each may take [`diddy_core::image_limits::MAX_DECODED_BYTES`].
const AT_ONCE: usize = 2;

/// Holds one message for each [`Decoder`].
static TAKEN: LazyLock<(Sender<()>, Receiver<()>)> = LazyLock::new(|| bounded(AT_ONCE));

/// A place among the pictures that are decoded, free again when dropped.
pub struct Decoder(());

impl Drop for Decoder {
    fn drop(&mut self) {
        TAKEN.1.try_recv().ok();
    }
}

impl Decoder {
    pub async fn acquire() -> Option<Self> {
        TAKEN.0.send(()).await.ok()?;
        Some(Self(()))
    }

    /// Runs `decode` in place, as there is no other thread for Rust.
    pub async fn run<T>(self, decode: impl FnOnce() -> Option<T>) -> Option<T> {
        decode()
    }

    /// [`decode_with_size`], by the browser where it can.
    pub async fn still(self, bytes: Arc<Vec<u8>>, side: u32) -> Option<(Frame, (u32, u32))> {
        if let Some(decoded) = by_browser(&bytes, side).await {
            return Some(decoded);
        }
        decode_with_size(&bytes, side)
    }
}

/// [`crate::preview_shrink::decode`] off the page's thread where the browser can.
pub async fn still(bytes: Arc<Vec<u8>>, side: u32, _cx: &AsyncApp) -> Option<Frame> {
    let decoder = Decoder::acquire().await?;
    decoder.still(bytes, side).await.map(|(frame, _)| frame)
}

async fn by_browser(bytes: &[u8], side: u32) -> Option<(Frame, (u32, u32))> {
    let upright = diddy_core::image_limits::upright(bytes)?;
    let mime = browser_type(&upright)?;
    let natural = (upright.width, upright.height);
    let (width, height) = browser_size(natural, side)?;
    let decoded = match page_decode(bytes, mime, natural.0, natural.1, width, height) {
        Ok(pending) => JsFuture::from(pending).await,
        Err(err) => Err(err),
    };
    let pixels = decoded
        .inspect_err(|err| tracing::debug!("the browser did not decode a picture: {err:?}"))
        .ok()?;
    let pixels = RgbaImage::from_raw(width, height, Uint8Array::new(&pixels).to_vec())?;
    Some((Frame::new(pixels), natural))
}
