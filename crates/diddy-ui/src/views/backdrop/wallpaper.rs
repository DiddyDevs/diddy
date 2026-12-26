//! The user's own background picture, decoded for the screen it is on: a photo
//! at its own size takes 50 MB, and as much again on the GPU. One that moves is
//! decoded while it plays, see [`crate::animations`].

use std::sync::Arc;

#[cfg(not(target_family = "wasm"))]
use gpui::prelude::*;
use gpui::{Context, RenderImage, Task, Window};
use image::imageops::FilterType;

use super::BackdropView;
use crate::animations::{self, Moving, Reel};

/// Larger files are not read.
const MAX_BYTES: u64 = 64 * 1024 * 1024;

pub(super) struct Wallpaper {
    path: String,
    /// The screen it is decoded for, in physical pixels.
    screen: (u32, u32),
    /// The picture, or of one that moves the first frame until it plays.
    image: Option<Arc<RenderImage>>,
    moves: bool,
    _load: Task<()>,
}

impl Wallpaper {
    pub(super) fn image(&self) -> Option<Arc<RenderImage>> {
        self.image.clone()
    }
}

/// The size of a picture of `natural` size that covers `screen` with no more
/// pixels than it shows; `None` if the picture is not larger.
fn covering(natural: (u32, u32), screen: (u32, u32)) -> Option<(u32, u32)> {
    let share = |of: (u32, u32)| f64::from(of.1) / f64::from(of.0.max(1));
    let scale = share((natural.0, screen.0)).max(share((natural.1, screen.1)));
    (scale < 1.).then(|| {
        let scaled = |side: u32| ((f64::from(side) * scale).round() as u32).max(1);
        (scaled(natural.0), scaled(natural.1))
    })
}

#[cfg(not(target_family = "wasm"))]
fn decode(path: &str, screen: (u32, u32)) -> anyhow::Result<RenderImage> {
    let size = super::file_metadata(path)?.len();
    anyhow::ensure!(
        size <= MAX_BYTES,
        diddy_i18n::t!("The picture exceeds 64 MiB.")
    );
    let bytes = std::fs::read(path)?;
    decode_bytes(&bytes, screen)
}
fn decode_bytes(bytes: &[u8], screen: (u32, u32)) -> anyhow::Result<RenderImage> {
    let (_, mut picture) = diddy_core::image_limits::decode(bytes).ok_or_else(|| {
        anyhow::anyhow!(diddy_i18n::t!(
            "The file is damaged, too big or not a picture."
        ))
    })?;
    if let Some((width, height)) = covering((picture.width(), picture.height()), screen) {
        picture = picture.resize_exact(width, height, FilterType::CatmullRom);
    }
    let frame = crate::preview_shrink::bgra(picture.into_rgba8());
    Ok(RenderImage::new(vec![frame]))
}

/// Whether the picture at `path` is a GIF, WebP or APNG that moves.
#[cfg(not(target_family = "wasm"))]
fn moves(path: &str) -> bool {
    std::fs::read(path).is_ok_and(|bytes| animations::moves(&bytes))
}

/// The pixels of the screen `window` is on, or of the window if it is larger.
fn screen_of(window: &Window, cx: &gpui::App) -> (u32, u32) {
    let screen = window
        .display(cx)
        .map_or(window.viewport_size(), |display| display.bounds().size)
        .max(&window.viewport_size());
    let scale = window.scale_factor();
    let pixels = |side: gpui::Pixels| (f32::from(side) * scale).ceil() as u32;
    (pixels(screen.width), pixels(screen.height))
}

impl BackdropView {
    /// The background picture at `path` once it is decoded.
    pub(super) fn wallpaper(
        &mut self,
        path: Option<&String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Arc<RenderImage>> {
        let Some(path) = path else {
            self.drop_wallpaper(cx);
            return None;
        };
        let screen = screen_of(window, cx);
        let shown = self.wallpaper.as_ref();
        if shown.is_none_or(|shown| shown.path != *path || shown.screen != screen) {
            super::clear_file_error(cx);
            // The same picture stays until it is there for the new screen.
            let before = self.wallpaper.take();
            let moved = before
                .as_ref()
                .is_some_and(|before| before.moves && before.path == *path);
            let image = before.and_then(|before| {
                let same = before.path == *path;
                let image = before.image?;
                if same {
                    return Some(image);
                }
                cx.drop_image(image, Some(&mut *window));
                None
            });
            let source = path.clone();
            let load = cx.spawn(async move |this, cx| {
                #[cfg(target_family = "wasm")]
                let decoded = async {
                    let bytes = diddy_core::chosen_files::background::read(&source).await?;
                    anyhow::ensure!(bytes.len() as u64 <= MAX_BYTES, "Background file too large");
                    anyhow::Ok((decode_bytes(&bytes, screen)?, animations::moves(&bytes)))
                }
                .await;
                #[cfg(not(target_family = "wasm"))]
                let decoded = cx
                    .background_spawn(async move {
                        let image = decode(&source, screen)?;
                        anyhow::Ok((image, moves(&source)))
                    })
                    .await;
                this.update(cx, |this, cx| {
                    let Some(wallpaper) = &mut this.wallpaper else {
                        return;
                    };
                    match decoded {
                        Ok((image, moves)) => {
                            wallpaper.moves = moves;
                            if let Some(old) = wallpaper.image.replace(Arc::new(image)) {
                                cx.drop_image(old, None);
                            }
                            cx.notify();
                        }
                        Err(err) => {
                            tracing::warn!("could not show the background: {err:#}");
                            let message = diddy_i18n::t!(
                                "Could not show this picture. {{error}}",
                                error = format!("{:#}", err)
                            );
                            super::set_file_error(&wallpaper.path, message, cx);
                        }
                    }
                })
                .ok();
            });
            self.wallpaper = Some(Wallpaper {
                path: path.clone(),
                screen,
                image,
                moves: moved,
                _load: load,
            });
        }
        let shown = self.wallpaper.as_mut()?;
        if shown.moves {
            let reel = Reel::File(path.into());
            let side = screen.0.max(screen.1);
            if let Moving::Ready(frame) = animations::moving(&reel, side, Some(cx.entity_id()), cx)
            {
                if let Some(first) = shown.image.take() {
                    cx.drop_image(first, Some(window));
                }
                return Some(frame);
            }
        }
        shown.image.clone()
    }

    pub(super) fn drop_wallpaper(&mut self, cx: &mut gpui::App) {
        if let Some(image) = self.wallpaper.take().and_then(|shown| shown.image) {
            cx.drop_image(image, None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_photo_gets_the_pixels_that_cover_the_screen() {
        assert_eq!(covering((4000, 3000), (1920, 1080)), Some((1920, 1440)));
        assert_eq!(covering((3000, 4000), (1920, 1080)), Some((1920, 2560)));
        assert_eq!(covering((8000, 1080), (1920, 1080)), None);
        assert_eq!(covering((1280, 720), (1920, 1080)), None);
        assert_eq!(covering((1920, 1080), (1920, 1080)), None);
    }

    #[test]
    fn a_wallpaper_is_decoded_to_the_screen() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("wall.png");
        image::RgbImage::from_pixel(400, 300, image::Rgb([200, 10, 20]))
            .save(&path)
            .unwrap();
        let path = path.to_str().unwrap();
        let image = decode(path, (100, 60)).unwrap();
        let size = image.size(0);
        assert_eq!((size.width.0, size.height.0), (100, 75));
        // BGRA.
        assert_eq!(&image.as_bytes(0).unwrap()[..4], [20, 10, 200, 255]);
    }

    #[test]
    fn a_picture_that_does_not_show_says_why() {
        let dir = tempfile::tempdir().unwrap();
        let why = |name: &str| {
            let path = dir.path().join(name);
            let error = decode(path.to_str().unwrap(), (100, 60)).unwrap_err();
            format!("{error:#}")
        };
        assert_eq!(why("moved.png"), "The file is not there any more.");
        std::fs::write(dir.path().join("notes.png"), "no picture").unwrap();
        assert_eq!(
            why("notes.png"),
            "The file is damaged, too big or not a picture."
        );
        let big = std::fs::File::create(dir.path().join("big.png")).unwrap();
        big.set_len(MAX_BYTES + 1).unwrap();
        assert_eq!(why("big.png"), "The picture exceeds 64 MiB.");
    }

    #[test]
    fn a_gif_moves_unless_it_has_one_picture() {
        let dir = tempfile::tempdir().unwrap();
        let gif = |frames: usize| {
            let path = dir.path().join(format!("{frames}.gif"));
            let mut encoder =
                image::codecs::gif::GifEncoder::new(std::fs::File::create(&path).unwrap());
            for _ in 0..frames {
                let picture = image::RgbaImage::from_pixel(8, 8, image::Rgba([200, 10, 20, 255]));
                encoder.encode_frame(image::Frame::new(picture)).unwrap();
            }
            drop(encoder);
            path.to_str().unwrap().to_owned()
        };
        assert!(moves(&gif(3)));
        assert!(!moves(&gif(1)));
        assert!(!moves("/nowhere"));
    }
}
