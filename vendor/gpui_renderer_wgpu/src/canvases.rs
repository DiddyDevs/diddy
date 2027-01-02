//! Diddy patch: images whose picture is on a canvas of the page. The browser copies it to the
//! texture itself, where pixels would have to be read back, copied into WebAssembly and out again.

use std::cell::RefCell;
use std::sync::{Arc, Weak};

use gpui::{AtlasKey, ImageId, RenderImage};
use web_sys::HtmlCanvasElement;

struct Painted {
    id: ImageId,
    /// The canvas is let go of after its image.
    image: Weak<RenderImage>,
    canvas: HtmlCanvasElement,
}

thread_local! {
    /// The canvases belong to the thread of the page, which is the one that draws.
    static PAINTED: RefCell<Vec<Painted>> = const { RefCell::new(Vec::new()) };
}

/// Draws what is on `canvas` for `image`. The image's own pixels are never shown; its size only
/// says the proportions. The canvas is read when the image is first drawn, and again if its texture
/// was lost. It must keep its size, and have a picture that the page may read.
///
/// Needs a browser whose WebGPU has `copyExternalImageToTexture`, or WebGL 2.
pub fn show_canvas(image: &Arc<RenderImage>, canvas: HtmlCanvasElement) {
    PAINTED.with_borrow_mut(|painted| {
        painted.retain(|painted| painted.image.strong_count() > 0);
        painted.push(Painted {
            id: image.id,
            image: Arc::downgrade(image),
            canvas,
        });
    });
}

/// The image that `key` stands for, if it is one.
pub(crate) fn image_of(key: &AtlasKey) -> Option<ImageId> {
    match key {
        AtlasKey::Image(params) => Some(params.image_id),
        _ => None,
    }
}

pub(crate) fn canvas_of(image: ImageId) -> Option<HtmlCanvasElement> {
    PAINTED.with_borrow(|painted| {
        let painted = painted.iter().find(|painted| painted.id == image)?;
        Some(painted.canvas.clone())
    })
}
