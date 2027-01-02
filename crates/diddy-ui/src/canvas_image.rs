//! Pictures of videos whose pixels GPUI never gets to see. In the browser they are on a canvas,
//! which the browser copies to the window itself. On Linux they are still as the decoder made them,
//! and the graphics card converts them.

#[cfg(target_os = "linux")]
use {
    diddy_core::{I420, Planar, i420_to_bgra},
    gpui_renderer_wgpu::{PlanarPicture, Plane, Planes},
};
#[cfg(any(target_family = "wasm", target_os = "linux"))]
use {
    gpui::RenderImage,
    image::{Frame, RgbaImage},
    std::sync::Arc,
};

#[cfg(target_family = "wasm")]
use web_sys::HtmlCanvasElement;

/// GPUI takes the proportions from the pixels of an image, so it gets a few empty ones.
#[cfg(any(target_family = "wasm", target_os = "linux"))]
fn stand_in(width: u32, height: u32) -> Arc<RenderImage> {
    let (width, height) = same_proportions(width, height);
    let pixels = RgbaImage::new(width, height);
    Arc::new(RenderImage::new(vec![Frame::new(pixels)]))
}

/// An image that shows `picture` in this size.
#[cfg(target_os = "linux")]
pub(crate) fn image_of(picture: Arc<dyn Planar>, width: u32, height: u32) -> Arc<RenderImage> {
    let image = stand_in(width, height);
    gpui_renderer_wgpu::show_planes(&image, Arc::new(Decoded(picture)), width, height);
    image
}

/// A picture of a call, for the renderer.
#[cfg(target_os = "linux")]
struct Decoded(Arc<dyn Planar>);

#[cfg(target_os = "linux")]
impl PlanarPicture for Decoded {
    fn planes(&self) -> Option<Planes<'_>> {
        let I420 {
            width,
            height,
            y,
            u,
            v,
            stride_y,
            stride_u,
            stride_v,
        } = self.0.planes()?;
        let plane = |data, stride| Plane { data, stride };
        Some(Planes {
            width,
            height,
            y: plane(y, stride_y),
            u: plane(u, stride_u),
            v: plane(v, stride_v),
        })
    }

    fn bgra(&self, width: u32, height: u32) -> Option<Vec<u8>> {
        Some(i420_to_bgra(&self.0.planes()?, (width, height))?.bgra)
    }
}

/// An image that shows what is on `canvas`. The canvas must keep its size.
#[cfg(target_family = "wasm")]
pub(crate) fn image_on(canvas: HtmlCanvasElement) -> Arc<RenderImage> {
    let image = stand_in(canvas.width(), canvas.height());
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
