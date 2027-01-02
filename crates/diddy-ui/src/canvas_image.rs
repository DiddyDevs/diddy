//! Pictures of videos in the browser that are on a canvas: the browser copies it to the window
//! itself, and their pixels never come to Rust.

#[cfg(target_family = "wasm")]
use {
    gpui::RenderImage,
    image::{Frame, RgbaImage},
    std::sync::Arc,
    web_sys::HtmlCanvasElement,
};

/// An image that shows what is on `canvas`. The canvas must keep its size.
#[cfg(target_family = "wasm")]
pub(crate) fn image_on(canvas: HtmlCanvasElement) -> Arc<RenderImage> {
    // GPUI takes the proportions from the pixels of an image, so it gets a few empty ones.
    let (width, height) = same_proportions(canvas.width(), canvas.height());
    let image = Arc::new(RenderImage::new(vec![Frame::new(RgbaImage::new(
        width, height,
    ))]));
    gpui_renderer_wgpu::show_canvas(&image, canvas);
    image
}

/// The smallest size with the proportions of this one: off by no more than a quarter of a pixel
/// when it is scaled to it, so that a picture drawn in its own size stays sharp.
fn same_proportions(width: u32, height: u32) -> (u32, u32) {
    let long = u64::from(width.max(height).max(1));
    let short = u64::from(width.min(height).max(1));
    let fits = |side: &u64| {
        let over = side * long % short;
        4 * over.min(short - over) <= *side
    };
    let side = (1..short).find(fits).unwrap_or(short);
    let other = (side * long + short / 2) / short;
    let (side, other) = (side as u32, other as u32);
    if width < height {
        (side, other)
    } else {
        (other, side)
    }
}

#[cfg(test)]
mod tests {
    use super::same_proportions;

    #[test]
    fn usual_videos_need_a_handful_of_pixels() {
        assert_eq!(same_proportions(1920, 1080), (16, 9));
        assert_eq!(same_proportions(720, 1280), (9, 16));
        assert_eq!(same_proportions(640, 480), (4, 3));
        assert_eq!(same_proportions(500, 500), (1, 1));
    }

    #[test]
    fn a_picture_keeps_its_size_to_a_quarter_of_a_pixel() {
        for width in (1..2000).step_by(37) {
            for height in (1..1300).step_by(7) {
                let (w, h) = same_proportions(width, height);
                assert!(w >= 1 && h >= 1 && w <= width && h <= height);
                // As wide or as high as the picture, whichever is less.
                let (long, short) = (width.max(height), width.min(height));
                let scaled = f64::from(w.max(h)) * f64::from(short) / f64::from(w.min(h));
                assert!(
                    (scaled - f64::from(long)).abs() <= 0.2501,
                    "{width} x {height} became {w} x {h}"
                );
            }
        }
    }

    #[test]
    fn nothing_is_too_narrow() {
        assert_eq!(same_proportions(1, 1080), (1, 1080));
        assert_eq!(same_proportions(1920, 1), (1920, 1));
        assert_eq!(same_proportions(0, 0), (1, 1));
    }
}
