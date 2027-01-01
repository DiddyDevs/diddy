//! Puts a picture of a message on the clipboard. Always as PNG: every program takes it, and
//! nothing the camera wrote along, such as the place, goes with it.

use std::sync::Arc;

use anyhow::{Context as _, anyhow};
use diddy_core::{CoreFuture, FetchFormat, MediaContent};
use gpui::{App, ClipboardEntry, ClipboardItem, Global, Image, ImageFormat, Task};
use image::DynamicImage;
use image::codecs::png::{CompressionType, FilterType, PngEncoder};

use crate::media_decoder::Decoder;
use crate::state::AppState;

/// A browser only lets a page copy directly after the click, and the picture is downloaded first.
pub const COPIES_PICTURES: bool = !cfg!(target_family = "wasm");

/// The longest side of a copied picture.
const SIDE: u32 = 8192;

/// How many copies were asked for, so that only the newest one writes.
#[derive(Default)]
struct Copies(u64);

impl Global for Copies {}

/// Downloads the picture of `media` and copies it. `None` if another picture was asked for
/// meanwhile, which takes its place.
pub fn copy(media: &MediaContent, cx: &mut App) -> Task<Option<anyhow::Result<()>>> {
    let copies = cx.default_global::<Copies>();
    copies.0 += 1;
    let number = copies.0;
    let core = AppState::global(cx).read(cx).core().clone();
    let request = core.fetch_media_source(media.source.clone(), FetchFormat::File);
    cx.spawn(async move |cx| {
        let image = png_of(request).await;
        cx.update(|cx| {
            if cx.default_global::<Copies>().0 != number {
                return None;
            }
            Some(image.map(|image| {
                cx.write_to_clipboard(ClipboardItem {
                    entries: vec![ClipboardEntry::Image(image)],
                });
            }))
        })
    })
}

/// The picture that `request` downloads, as a PNG.
async fn png_of(request: CoreFuture<Arc<Vec<u8>>>) -> anyhow::Result<Image> {
    let bytes = request.await?;
    let decoder = Decoder::acquire().await.context("no decoder")?;
    decoder
        .run(move || encode_png(&bytes).map(|png| Image::from_bytes(ImageFormat::Png, png)))
        .await
        .ok_or_else(|| anyhow!(diddy_i18n::t!("This is not a picture Diddy can read.")))
}

/// The first frame of the picture in `bytes`, upright, as a PNG with eight bits a channel.
fn encode_png(bytes: &[u8]) -> Option<Vec<u8>> {
    let (picture, _) = crate::preview_shrink::picture(bytes, SIDE)?;
    let picture = if picture.color().has_alpha() {
        DynamicImage::ImageRgba8(picture.into_rgba8())
    } else {
        DynamicImage::ImageRgb8(picture.into_rgb8())
    };
    let mut png = Vec::new();
    let encoder =
        PngEncoder::new_with_quality(&mut png, CompressionType::Fast, FilterType::Adaptive);
    picture.write_with_encoder(encoder).ok()?;
    Some(png)
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use image::{Frame, RgbaImage};

    use super::*;

    fn copied(bytes: &[u8]) -> RgbaImage {
        let png = encode_png(bytes).expect("a picture");
        image::load_from_memory_with_format(&png, image::ImageFormat::Png)
            .expect("png")
            .into_rgba8()
    }

    #[test]
    fn a_turned_photo_is_copied_upright_in_its_colours() {
        let heic = include_bytes!("../../diddy-core/src/fixtures/heif/rotated.heic");
        let picture = copied(heic);
        assert_eq!(picture.dimensions(), (112, 160));
        // Turned a quarter, so the blue quarter is at the top left: red and blue are not swapped.
        let [r, g, b, a] = picture.get_pixel(28, 40).0;
        assert!(b > 180 && g < 90 && r < 60 && a == 255, "{r} {g} {b} {a}");
    }

    #[test]
    fn a_moving_picture_gives_its_first_frame() {
        let mut bytes = Vec::new();
        {
            let mut encoder = image::codecs::gif::GifEncoder::new(&mut bytes);
            for red in [255, 0] {
                let pixels = RgbaImage::from_pixel(8, 8, image::Rgba([red, 0, 0, 255]));
                encoder.encode_frame(Frame::new(pixels)).expect("gif");
            }
        }
        assert_eq!(copied(&bytes).get_pixel(0, 0).0, [255, 0, 0, 255]);
    }

    #[test]
    fn a_picture_without_transparency_gets_none() {
        let mut bytes = Vec::new();
        DynamicImage::ImageRgb16(image::ImageBuffer::from_pixel(
            4,
            3,
            image::Rgb([u16::MAX; 3]),
        ))
        .write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Png)
        .expect("encode");
        let png = encode_png(&bytes).expect("a picture");
        let picture = image::load_from_memory(&png).expect("png");
        assert_eq!(picture.color(), image::ColorType::Rgb8);
        assert!(encode_png(b"not a picture").is_none());
    }
}
