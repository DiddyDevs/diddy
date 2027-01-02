#[cfg_attr(target_family = "wasm", path = "backdrop/browser_video.rs")]
mod video;
mod wallpaper;

use std::fmt::Write as _;
use std::sync::Arc;
use std::time::Duration;

use crate::theme::img;
use gpui::prelude::*;
use gpui::{
    AnyElement, App, Context, Hsla, Image, ImageFormat, ObjectFit, Pixels, Size, Task, Window, div,
    linear_color_stop, linear_gradient, px, rgb,
};

use crate::background_model::AppBackground;
use crate::settings;
use crate::theme::ActiveTheme as _;
use crate::theme_data::{Backdrop, Glow, Motion, Shape, ShapeLayer, backdrop};

/// Edge of the square every shape layer repeats in.
pub const TILE: u32 = 720;
/// Pixels the shapes move per [`STEP`]; a divisor of [`TILE`].
const STEP_PX: u32 = 2;
const STEP: Duration = Duration::from_millis(250);

/// Edge of the picture of the shapes in physical pixels: as many as the tile
/// covers on this screen, at most two per logical pixel. `img` would always
/// rasterise two, 8 MiB in RAM and again on the GPU.
fn tile_pixels(scale_factor: f32) -> u32 {
    (TILE as f32 * scale_factor.clamp(1., 2.)).round() as u32
}

/// `0xRRGGBB` as an SVG colour.
fn hex(color: u32) -> String {
    format!("#{color:06x}")
}

/// A fraction in percent, without float noise (`60`, not `60.000004`).
fn percent(fraction: f32) -> f32 {
    (fraction * 10_000.).round() / 100.
}

/// The two glows as an SVG of 100 × 100 units stretched to the window
/// (`preserveAspectRatio="none"`), so one unit is 1 % of its width or height.
/// Soft gradients need few pixels, whatever the size of the window.
pub fn glow_svg(glows: &[Glow]) -> String {
    let mut svg = String::from(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="128" height="128" viewBox="0 0 100 100" preserveAspectRatio="none"><defs>"#,
    );
    for (ix, glow) in glows.iter().enumerate() {
        let (cx, cy) = (percent(glow.at.0), percent(glow.at.1));
        let (rx, ry) = (percent(glow.radii.0), percent(glow.radii.1));
        let _ = write!(
            svg,
            r#"<radialGradient id="g{ix}" gradientUnits="userSpaceOnUse" cx="0" cy="0" r="1" gradientTransform="translate({cx} {cy}) scale({rx} {ry})">"#
        );
        for (offset, alpha) in glow.stops {
            let _ = write!(
                svg,
                r#"<stop offset="{offset}" stop-color="{}" stop-opacity="{alpha}"/>"#,
                hex(glow.color)
            );
        }
        svg.push_str("</radialGradient>");
    }
    svg.push_str("</defs>");
    for ix in 0..glows.len() {
        let _ = write!(
            svg,
            r#"<rect width="100" height="100" fill="url(#g{ix})"/>"#
        );
    }
    svg.push_str("</svg>");
    svg
}

const HEART: &str = "M0 .95C-.3 .72 -1 .25 -1 -.28C-1 -.7 -.7 -.98 -.38 -.98C-.18 -.98 -.05 -.86 0 -.7C.05 -.86 .18 -.98 .38 -.98C.7 -.98 1 -.7 1 -.28C1 .25 .3 .72 0 .95Z";
const STAR: &str = "M0 -1Q.12 -.12 1 0Q.12 .12 0 1Q-.12 .12 -1 0Q-.12 -.12 0 -1Z";

/// One shape at `(x, y)`; `gradient` names the soft-edged fill of dots.
fn shape_svg(svg: &mut String, layer: &ShapeLayer, x: f32, y: f32, gradient: &str) {
    let fill = hex(layer.color);
    let alpha = layer.alpha;
    let _ = match layer.shape {
        Shape::Heart { scale } => write!(
            svg,
            r#"<path transform="translate({x} {y}) scale({scale})" fill="{fill}" fill-opacity="{alpha}" d="{HEART}"/>"#
        ),
        Shape::Star { scale } => write!(
            svg,
            r#"<path transform="translate({x} {y}) scale({scale})" fill="{fill}" fill-opacity="{alpha}" d="{STAR}"/>"#
        ),
        Shape::Dot { edge, .. } => write!(
            svg,
            r#"<circle cx="{x}" cy="{y}" r="{edge}" fill="url(#{gradient})"/>"#
        ),
        Shape::Confetti { angle } => write!(
            svg,
            r#"<rect x="{}" y="{}" width="4" height="10" rx="1.5" transform="rotate({angle} {x} {y})" fill="{fill}" fill-opacity="{alpha}"/>"#,
            x - 2.,
            y - 5.
        ),
    };
}

/// The shape layers as one [`TILE`] px square SVG that repeats without a
/// seam: every layer repeats `TILE / layer.tile` times each way. `img`
/// rasterises it `pixels` wide, twice the size written into it.
pub fn shapes_svg(layers: &[ShapeLayer], pixels: u32) -> String {
    let edge = pixels as f32 / 2.;
    let mut svg = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{edge}" height="{edge}" viewBox="0 0 {TILE} {TILE}"><defs>"#
    );
    for (ix, layer) in layers.iter().enumerate() {
        if let Shape::Dot { radius, edge } = layer.shape {
            // Solid out to `radius`, transparent at `edge`, as the previous
            // client's `radial-gradient(circle, c 0 2.5px, transparent 3.5px)`.
            let _ = write!(
                svg,
                r#"<radialGradient id="d{ix}"><stop offset="{}" stop-color="{c}" stop-opacity="{a}"/><stop offset="1" stop-color="{c}" stop-opacity="0"/></radialGradient>"#,
                radius / edge,
                c = hex(layer.color),
                a = layer.alpha,
            );
        }
    }
    svg.push_str("</defs>");
    for (ix, layer) in layers.iter().enumerate() {
        let count = TILE / layer.tile.max(1);
        let gradient = format!("d{ix}");
        for row in 0..count {
            for column in 0..count {
                let x = layer.at.0 + (column * layer.tile) as f32;
                let y = layer.at.1 + (row * layer.tile) as f32;
                shape_svg(&mut svg, layer, x, y, &gradient);
            }
        }
    }
    svg.push_str("</svg>");
    svg
}

/// How far the shapes have moved down after `steps` steps of [`STEP_PX`]
/// pixels, in `0..TILE`.
pub fn shape_offset(motion: Motion, steps: u64) -> f32 {
    let travelled = (steps % u64::from(TILE / STEP_PX) * u64::from(STEP_PX)) as f32;
    match motion {
        Motion::Fall => travelled,
        Motion::Rise => (TILE as f32 - travelled) % TILE as f32,
        Motion::Still => 0.,
    }
}

/// Top left corners of the tiles that cover a window of `size` when the
/// layer has moved down by `offset`.
pub fn tile_origins(size: Size<f32>, offset: f32) -> Vec<(f32, f32)> {
    let tile = TILE as f32;
    let mut origins = Vec::new();
    // The row above the window only shows once the layer has moved.
    let mut y = if offset > 0. { offset - tile } else { offset };
    while y < size.height {
        let mut x = 0.;
        while x < size.width {
            origins.push((x, y));
            x += tile;
        }
        y += tile;
    }
    origins
}

/// The pictures of one theme, built once per screen scale.
struct Pictures {
    theme: &'static str,
    tile_pixels: u32,
    glows: Arc<Image>,
    shapes: Option<Arc<Image>>,
}

impl Pictures {
    fn new(backdrop: &Backdrop, tile_pixels: u32, cx: &mut App) -> Self {
        let svg = |source: String, cx: &mut App| {
            let image = Arc::new(Image::from_bytes(ImageFormat::Svg, source.into()));
            image.claim_asset(cx);
            image
        };
        Self {
            theme: backdrop.theme,
            tile_pixels,
            glows: svg(glow_svg(&backdrop.glows), cx),
            shapes: (!backdrop.shapes.is_empty())
                .then(|| svg(shapes_svg(backdrop.shapes, tile_pixels), cx)),
        }
    }

    fn release(self, cx: &mut App) {
        self.glows.release_asset(cx);
        if let Some(shapes) = self.shapes {
            shapes.release_asset(cx);
        }
    }
}

/// Why the background file at `path` does not show, for the settings page.
struct FileError {
    path: String,
    message: String,
}

impl gpui::Global for FileError {}

pub(crate) fn file_error<'a>(path: Option<&str>, cx: &'a App) -> Option<&'a str> {
    let error = cx.try_global::<FileError>()?;
    (path == Some(error.path.as_str())).then_some(&error.message)
}

fn set_file_error(path: &str, message: String, cx: &mut App) {
    cx.set_global(FileError {
        path: path.to_owned(),
        message,
    });
    cx.refresh_windows();
}

fn clear_file_error(cx: &mut App) {
    if cx.has_global::<FileError>() {
        cx.remove_global::<FileError>();
    }
}

/// The background is used where the user has it, so it may be gone.
#[cfg(not(target_family = "wasm"))]
fn file_metadata(path: &str) -> anyhow::Result<std::fs::Metadata> {
    std::fs::metadata(path).map_err(|err| match err.kind() {
        std::io::ErrorKind::NotFound => {
            anyhow::anyhow!(diddy_i18n::t!("The file is not there any more."))
        }
        _ => err.into(),
    })
}

/// Paints the backdrop of the current theme over the window colour; nothing
/// for themes without one. Put it first into a full-size, relative parent.
pub struct BackdropView {
    pictures: Option<Pictures>,
    video: Option<video::Video>,
    wallpaper: Option<wallpaper::Wallpaper>,
    volume: f32,
    steps: u64,
    ticker: Option<Task<()>>,
}

impl BackdropView {
    fn drop_pictures(&mut self, cx: &mut App) {
        if let Some(pictures) = self.pictures.take() {
            pictures.release(cx);
        }
    }

    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe_window_activation(window, |_, _, cx| cx.notify())
            .detach();
        cx.observe(&settings::store(cx), |_, _, cx| cx.notify())
            .detach();
        cx.on_release(|this, cx| {
            this.drop_pictures(cx);
            if let Some(frame) = this.video.take().and_then(|video| video.into_frame()) {
                cx.drop_image(frame, None);
            }
            this.drop_wallpaper(cx);
        })
        .detach();
        Self {
            pictures: None,
            video: None,
            wallpaper: None,
            volume: 0.,
            steps: 0,
            ticker: None,
        }
    }

    /// Frees the textures of what is drawn behind the app; it is not on screen.
    /// Also releases the background video decoder and audio feed while the
    /// window is hidden so OpenH264 and PCM buffers are not held off screen;
    /// it reopens seamlessly on the next active frame.
    pub fn free_textures(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let pictures = self.pictures.iter().flat_map(|pictures| {
            let shapes = pictures.shapes.clone();
            [Some(pictures.glows.clone()), shapes]
        });
        let mut drawn: Vec<_> = pictures
            .flatten()
            .filter_map(|image| image.get_render_image(window, cx))
            .collect();
        drawn.extend(self.wallpaper.as_ref().and_then(|shown| shown.image()));
        if let Some(frame) = self.video.take().and_then(|video| video.into_frame()) {
            drawn.push(frame);
        }
        for image in drawn {
            cx.drop_image(image, Some(&mut *window));
        }
    }

    /// Moves the shapes [`STEP_PX`] pixels per [`STEP`] while the window is
    /// active.
    fn tick(&mut self, moving: bool, window: &mut Window, cx: &mut Context<Self>) {
        if !moving || !window.is_window_active() {
            self.ticker = None;
            return;
        }
        if self.ticker.is_some() {
            return;
        }
        self.ticker = Some(cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(STEP).await;
                let Ok(()) = this.update(cx, |this, cx| {
                    this.steps = this.steps.wrapping_add(1);
                    cx.notify();
                }) else {
                    break;
                };
            }
        }));
    }
}

fn user_background(
    background: AppBackground,
    picture: Option<Arc<gpui::RenderImage>>,
    cx: &App,
) -> AnyElement {
    let monochrome = cx.theme().monochrome;
    let color = |hex: u32| {
        let color = Hsla::from(rgb(hex));
        if monochrome { color.grayscale() } else { color }
    };
    div()
        .absolute()
        .inset_0()
        .overflow_hidden()
        .when_some(background.gradient, |el, gradient| {
            el.bg(linear_gradient(
                gradient.angle,
                linear_color_stop(color(gradient.from), 0.),
                linear_color_stop(color(gradient.to), 1.),
            ))
        })
        .children(picture.map(|picture| {
            img(picture)
                .absolute()
                .inset_0()
                .size_full()
                .object_fit(ObjectFit::Cover)
        }))
        .into_any_element()
}

impl Render for BackdropView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::media_budget::begin(cx);
        let chosen = crate::background_model::AppBackground::from_settings(
            settings::store(cx).read(cx).settings(),
        )
        .located(&settings::data_folder(cx));
        self.volume = chosen.volume;
        let frame = self.video_frame(&chosen, window, cx);
        let picture = self.wallpaper(chosen.image.as_ref(), window, cx).or(frame);
        if chosen.is_shown() {
            self.drop_pictures(cx);
            self.ticker = None;
            return user_background(chosen, picture, cx);
        }
        let theme_id = cx.theme().id;
        // The desktop takes its place.
        let through = cx.theme().sees_through();
        let Some(backdrop) = backdrop(theme_id).filter(|_| !through) else {
            self.drop_pictures(cx);
            self.ticker = None;
            return div().into_any_element();
        };
        let pixels = tile_pixels(window.scale_factor());
        let shown = self.pictures.as_ref().map(|p| (p.theme, p.tile_pixels));
        if shown != Some((theme_id, pixels)) {
            self.drop_pictures(cx);
        }
        let moving = backdrop.motion != Motion::Still;
        self.tick(moving, window, cx);
        let pictures = self
            .pictures
            .get_or_insert_with(|| Pictures::new(backdrop, pixels, cx));
        let viewport = window.viewport_size();
        let size = Size {
            width: f32::from(viewport.width),
            height: f32::from(viewport.height),
        };
        let offset = shape_offset(backdrop.motion, self.steps);
        let tile: Pixels = px(TILE as f32);
        let tiles = pictures.shapes.clone().map(|shapes| {
            tile_origins(size, offset).into_iter().map(move |(x, y)| {
                img(shapes.clone())
                    .absolute()
                    .left(px(x))
                    .top(px(y))
                    .size(tile)
            })
        });
        div()
            .absolute()
            .inset_0()
            .overflow_hidden()
            .child(
                img(pictures.glows.clone())
                    .absolute()
                    .inset_0()
                    .size_full()
                    .object_fit(ObjectFit::Fill),
            )
            .children(tiles.into_iter().flatten())
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme_data::{BACKDROPS, THEMES};

    #[test]
    fn every_backdrop_belongs_to_a_theme() {
        for backdrop in &BACKDROPS {
            assert!(
                THEMES.iter().any(|theme| theme.id == backdrop.theme),
                "{}",
                backdrop.theme
            );
            for layer in backdrop.shapes {
                assert_eq!(
                    TILE % layer.tile,
                    0,
                    "{} tile {}",
                    backdrop.theme,
                    layer.tile
                );
            }
        }
        assert!(backdrop("dark").is_none());
        assert_eq!(backdrop("diddy").map(|b| b.window), Some(0x140916));
    }

    #[test]
    fn glows_are_ellipses_in_percent_of_the_window() {
        let svg = glow_svg(&backdrop("diddy").unwrap().glows);
        assert!(svg.contains(r#"preserveAspectRatio="none""#));
        assert!(svg.contains("translate(0 0) scale(60 55)"));
        assert!(svg.contains("translate(100 100) scale(45 40)"));
        assert!(
            svg.contains(r##"<stop offset="0.45" stop-color="#872d50" stop-opacity="0.22"/>"##)
        );
        assert_eq!(svg.matches("<rect").count(), 2);
    }

    #[test]
    fn every_layer_fills_the_tile() {
        let svg = shapes_svg(backdrop("valentine").unwrap().shapes, TILE);
        // 3 × 3 + 4 × 4 + 2 × 2 + 6 × 6 hearts.
        assert_eq!(svg.matches("<path").count(), 9 + 16 + 4 + 36);
        let snow = shapes_svg(backdrop("christmas").unwrap().shapes, TILE);
        assert_eq!(snow.matches("<circle").count(), 9 + 16 + 4 + 36);
        assert_eq!(snow.matches("<radialGradient").count(), 4);
    }

    #[test]
    fn shapes_get_the_pixels_of_the_screen() {
        assert_eq!(tile_pixels(1.), 720);
        assert_eq!(tile_pixels(1.25), 900);
        assert_eq!(tile_pixels(2.), 1440);
        assert_eq!(tile_pixels(3.), 1440);
        assert_eq!(tile_pixels(0.), 720);
        let svg = shapes_svg(&[], tile_pixels(1.));
        assert!(svg.contains(r#"width="360" height="360" viewBox="0 0 720 720""#));
    }

    #[test]
    fn shapes_loop_without_a_jump() {
        assert_eq!(shape_offset(Motion::Fall, 0), 0.);
        assert_eq!(shape_offset(Motion::Fall, 1), 2.);
        assert_eq!(shape_offset(Motion::Fall, 359), 718.);
        assert_eq!(shape_offset(Motion::Fall, 360), 0.);
        assert_eq!(shape_offset(Motion::Rise, 0), 0.);
        assert_eq!(shape_offset(Motion::Rise, 1), 718.);
        assert_eq!(shape_offset(Motion::Still, 300), 0.);
        assert_eq!(STEP_PX as f32 / STEP.as_secs_f32(), 8.);
        assert_eq!(TILE % STEP_PX, 0);
    }

    #[test]
    fn tiles_cover_the_window() {
        let size = Size {
            width: 1280.,
            height: 800.,
        };
        assert_eq!(
            tile_origins(size, 0.),
            [(0., 0.), (720., 0.), (0., 720.), (720., 720.)]
        );
        let moved = tile_origins(size, 100.);
        assert_eq!(moved.first(), Some(&(0., -620.)));
        assert_eq!(moved.last(), Some(&(720., 100.)));
    }
}
