//! The tabs in the system's own bar, whose glass follows the finger from tab to tab. The system
//! draws what is in it, so the icons and the own picture become pictures of its kind here.

use std::collections::HashMap;
use std::io::Cursor;
use std::sync::Arc;

use gpui::{
    App, DevicePixels, Global, ImageId, NativeView, RenderImage, SharedString, SvgSize, Window,
    size,
};
use image::{ImageFormat, RgbaImage, imageops};

use super::tabs::{GLYPH, SIDE, Tab, count_text, under_bar};
use crate::components::initials;
use crate::native::{SystemTab, TabBar, TabPicture, native};
use crate::state::AppState;
use crate::theme::ActiveTheme as _;
use crate::views::sidebar::own_display_name;

/// What was made for the bar so far.
#[derive(Default)]
struct Pictures {
    glyphs: HashMap<(&'static str, i32), Arc<Vec<u8>>>,
    /// The own picture and what it was made from.
    own: Option<(ImageId, Arc<Vec<u8>>)>,
}

impl Global for Pictures {}

/// The bar of the system, showing what the app shows. `None` where it has none.
pub fn system_bar(window: &mut Window, cx: &mut App) -> Option<NativeView> {
    let show = native(cx)?.tab_bar;
    let scale = window.scale_factor();
    let view = window.current_view();
    let state = AppState::global(cx);
    let (counts, shown, user_id, name, avatar) = {
        let state = state.read(cx);
        let user_id = state.own_user_id().unwrap_or_default().to_owned();
        (
            Tab::ALL.map(|tab| tab.badge(state)),
            Tab::shown(state),
            user_id.clone(),
            own_display_name(state, &user_id),
            state.own_avatar_url.clone(),
        )
    };
    let photo = avatar
        .and_then(|uri| crate::images::thumbnail(&uri, GLYPH as u32, Some(view), cx))
        .and_then(|image| own_photo(&image, scale, cx));
    let tabs = Tab::ALL
        .into_iter()
        .zip(counts)
        .map(|(tab, count)| {
            let (picture, selected) = match tab.icon() {
                Some(icon) => (
                    TabPicture::Glyph(glyph(icon.path(), GLYPH, scale, cx)?),
                    TabPicture::Glyph(glyph(icon.path_filled(), GLYPH, scale, cx)?),
                ),
                None => {
                    let picture = match &photo {
                        Some(photo) => TabPicture::Photo(photo.clone()),
                        None => TabPicture::Letters {
                            text: initials(&name, false).into(),
                            disc: crate::phone_theme::initials_disc(cx.theme(), &user_id),
                            color: cx.theme().foreground,
                        },
                    };
                    (picture.clone(), picture)
                }
            };
            Some(SystemTab {
                label: tab.label().into(),
                picture,
                selected,
                badge: (count > 0).then(|| SharedString::from(count_text(count))),
            })
        })
        .collect::<Option<Vec<_>>>()?;
    let theme = cx.theme();
    let bar = TabBar {
        tabs,
        selected: Tab::ALL.iter().position(|tab| *tab == shown)?,
        dark: theme.dark,
        tint: theme.foreground,
        badge: theme.primary,
        scale,
        picture: GLYPH,
        side: SIDE,
        under: under_bar(super::insets().bottom.into()),
    };
    show(&bar, window, cx)
}

pub(super) fn glyph(
    path: &'static str,
    points: f32,
    scale: f32,
    cx: &mut App,
) -> Option<Arc<Vec<u8>>> {
    let side = DevicePixels((points * scale).round() as i32);
    let key = (path, side.0);
    if let Some(made) = cx.default_global::<Pictures>().glyphs.get(&key) {
        return Some(made.clone());
    }
    let svg = cx.asset_source().load(path).ok()??;
    let renderer = cx.svg_renderer();
    let drawn = renderer
        .parse_svg(&svg)
        .and_then(|svg| renderer.render_parsed(&svg, SvgSize::ExactSize(size(side, side))))
        .ok()?;
    let made = Arc::new(png(&pixels(&drawn)?)?);
    let pictures = cx.default_global::<Pictures>();
    pictures.glyphs.insert(key, made.clone());
    Some(made)
}

fn own_photo(image: &RenderImage, scale: f32, cx: &mut App) -> Option<Arc<Vec<u8>>> {
    let pictures = cx.default_global::<Pictures>();
    if let Some((_, made)) = pictures.own.as_ref().filter(|(from, _)| *from == image.id) {
        return Some(made.clone());
    }
    let made = disc(&pixels(image)?, (GLYPH * scale).round() as u32);
    let made = Arc::new(png(&made)?);
    pictures.own = Some((image.id, made.clone()));
    Some(made)
}

/// The first frame of what GPUI keeps as BGRA.
fn pixels(image: &RenderImage) -> Option<RgbaImage> {
    let side = image.size(0);
    let mut bytes = image.as_bytes(0)?.to_vec();
    for pixel in bytes.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    RgbaImage::from_raw(side.width.0 as u32, side.height.0 as u32, bytes)
}

fn png(picture: &RgbaImage) -> Option<Vec<u8>> {
    let mut bytes = Cursor::new(Vec::new());
    picture.write_to(&mut bytes, ImageFormat::Png).ok()?;
    Some(bytes.into_inner())
}

/// The middle of `picture` as a disc, `side` pixels wide.
fn disc(picture: &RgbaImage, side: u32) -> RgbaImage {
    let (width, height) = picture.dimensions();
    let square = width.min(height);
    let middle = imageops::crop_imm(
        picture,
        (width - square) / 2,
        (height - square) / 2,
        square,
        square,
    );
    let filter = imageops::FilterType::CatmullRom;
    let mut disc = imageops::resize(&middle.to_image(), side, side, filter);
    let radius = side as f32 / 2.;
    for (x, y, pixel) in disc.enumerate_pixels_mut() {
        let from_middle = (x as f32 + 0.5 - radius).hypot(y as f32 + 0.5 - radius);
        // Soft over the last pixel.
        let inside = (radius - from_middle + 0.5).clamp(0., 1.);
        pixel.0[3] = (f32::from(pixel.0[3]) * inside).round() as u8;
    }
    disc
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Frame, Rgba};

    #[test]
    fn the_own_picture_becomes_a_disc_of_its_middle() {
        // Red with green ends.
        let wide = RgbaImage::from_fn(40, 20, |x, _| match x {
            10..30 => Rgba([255, 0, 0, 255]),
            _ => Rgba([0, 255, 0, 255]),
        });
        let disc = disc(&wide, 60);
        assert_eq!(disc.dimensions(), (60, 60));
        assert_eq!(disc.get_pixel(30, 30).0, [255, 0, 0, 255]);
        assert_eq!(disc.get_pixel(1, 30).0, [255, 0, 0, 255]);
        for corner in [(0, 0), (59, 0), (0, 59), (59, 59), (7, 7)] {
            assert_eq!(disc.get_pixel(corner.0, corner.1).0[3], 0, "{corner:?}");
        }
    }

    #[test]
    fn colours_come_out_as_they_went_in() {
        let orange = RgbaImage::from_pixel(2, 2, Rgba([0, 128, 255, 200]));
        let image = RenderImage::new(vec![Frame::new(orange)]);
        let pixels = pixels(&image).unwrap();
        assert_eq!(pixels.get_pixel(1, 1).0, [255, 128, 0, 200]);
        let read = image::load_from_memory(&png(&pixels).unwrap()).unwrap();
        assert_eq!(read.to_rgba8(), pixels);
    }
}
