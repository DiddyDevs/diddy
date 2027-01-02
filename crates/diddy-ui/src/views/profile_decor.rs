//! Nameplates behind member and DM rows, and the frame and effect of a
//! profile card. The rules (what is drawn, sizes, timing, particles) are in
//! `diddy_core::profile_decor`; this only draws them.

use std::sync::Arc;
use std::time::Duration;

use crate::theme::img;
use diddy_core::profile_decor::{
    EffectLayer, EffectParticle, EffectPreset, FrameAnchor, FrameLayer, FrameOrder, FramePixels,
    FramePreset, NameplateBackground, NameplateFit, NameplateLayers, ProfileEffect, ProfileFrame,
    effect_layer_rect, frame_pixels, layer_state_at, nameplate, preset_particles,
    resolve_nameplate,
};
use diddy_core::{FetchFormat, MediaSourceRef, UserProfile};
use gpui::prelude::*;
use gpui::{
    Animation, AnimationExt as _, AnyElement, App, BoxShadow, Div, ElementId, EntityId, Hsla,
    ObjectFit, Pixels, RenderImage, Rgba, SharedString, Window, div, ease_in_out,
    linear_color_stop, linear_gradient, px, relative, rgb, rgba,
};

use crate::animations::{self, Moving, Reel};
use crate::assets::{VINE_CORNER, VINE_CORNER_FLIPPED};
use crate::components::{h_flex, motion};
use crate::images;
use crate::media_cache;
use crate::nameplate_video;
use crate::profile_model::parse_color;
use crate::views::positioned_image::positioned_image;

/// The viewer's switches (Settings → Appearance).
#[derive(Clone, Copy, Debug)]
pub struct DecorPrefs {
    /// Nameplates may move (flowing gradients, animated pictures).
    pub animate_nameplates: bool,
    /// Profile effects play; otherwise they stand still.
    pub effects: bool,
    pub frames: bool,
}

pub fn decor_prefs(cx: &App) -> DecorPrefs {
    let settings = crate::settings::store(cx).read(cx).settings();
    let still = crate::settings::saves_power(cx);
    DecorPrefs {
        animate_nameplates: settings.show_nameplates && !still,
        effects: settings.show_profile_effects && !still,
        frames: settings.show_profile_frames,
    }
}

/// What a row of `profile` draws behind it, if anything.
pub fn nameplate_of(profile: Option<&UserProfile>, cx: &App) -> Option<NameplateLayers> {
    let plate = nameplate(profile.and_then(|p| p.diddy.as_ref()))?;
    resolve_nameplate(&plate, decor_prefs(cx).animate_nameplates)
}

/// The longest side of a nameplate's picture; it can be zoomed in on.
const PLATE_SIDE: u32 = 800;

fn picture(mxc: &str, animate: bool, view: EntityId, cx: &mut App) -> Option<Arc<RenderImage>> {
    if animate {
        // The whole file: a server's thumbnail of a GIF stands still, and
        // an animated PNG needs its frames split out to move.
        let source = MediaSourceRef::Plain(mxc.to_owned());
        let reel = Reel::Media((source, FetchFormat::File));
        match animations::moving(&reel, PLATE_SIDE, Some(view), cx) {
            Moving::Ready(frame) => Some(frame),
            Moving::Loading => None,
            // Not a picture we decode ourselves: the server's still thumbnail
            // beats an empty row.
            Moving::Failed => images::banner(mxc, Some(view), cx),
        }
    } else {
        images::banner(mxc, Some(view), cx)
    }
}

/// One piece of the nameplate gradient, a share of the row's width.
#[derive(Clone, Copy, Debug, PartialEq)]
struct GradientPiece {
    /// Share of the row's width, 0..=1.
    share: f32,
    /// Where on the whole gradient (0 first colour, 0.5 second, 1 third) the
    /// piece starts and ends.
    from: f32,
    to: f32,
}

/// The pieces that show the part `from`..`to` (positions on the whole
/// gradient) in a row: GPUI gradients have two stops, so the middle colour
/// splits the row into two pieces, each with its own two-stop gradient. A
/// window that does not reach the middle colour is one piece.
fn gradient_pieces(from: f32, to: f32) -> Vec<GradientPiece> {
    let (from, to) = (from.clamp(0., 1.), to.clamp(0., 1.));
    let span = (to - from).max(f32::EPSILON);
    if to <= 0.5 || from >= 0.5 {
        return vec![GradientPiece {
            share: 1.,
            from,
            to,
        }];
    }
    let left = (0.5 - from) / span;
    vec![
        GradientPiece {
            share: left,
            from,
            to: 0.5,
        },
        GradientPiece {
            share: 1. - left,
            from: 0.5,
            to,
        },
    ]
}

/// The part of the gradient a row shows `delta` of the way through a
/// there-and-back flow (all of it while standing still).
fn gradient_window(flow: Option<f32>) -> (f32, f32) {
    match flow {
        None => (0., 1.),
        Some(delta) => {
            let start = flow_offset(delta) / FLOW_WIDTH;
            (start, start + 1. / FLOW_WIDTH)
        }
    }
}

/// The colour at `at` (0..=1) of a gradient through three colours.
fn colour_at(stops: [Hsla; 3], at: f32) -> Hsla {
    let (a, b, t) = if at <= 0.5 {
        (stops[0], stops[1], at * 2.)
    } else {
        (stops[1], stops[2], (at - 0.5) * 2.)
    };
    let (a, b) = (a.to_rgb(), b.to_rgb());
    let mix = |a: f32, b: f32| a + (b - a) * t;
    Hsla::from(Rgba {
        r: mix(a.r, b.r),
        g: mix(a.g, b.g),
        b: mix(a.b, b.b),
        a: mix(a.a, b.a),
    })
}

/// The gradient of a nameplate as pieces side by side, rounded where they
/// meet the row's corners (clipping to a rectangle does not round them).
fn gradient_row(stops: [Hsla; 3], flow: Option<f32>, rounding: Pixels) -> Div {
    let (from, to) = gradient_window(flow);
    let pieces = gradient_pieces(from, to);
    let last = pieces.len() - 1;
    h_flex()
        .absolute()
        .inset_0()
        .children(pieces.into_iter().enumerate().map(|(ix, piece)| {
            div()
                .h_full()
                .w(relative(piece.share))
                .when(ix == 0, |el| el.rounded_tl(rounding).rounded_bl(rounding))
                .when(ix == last, |el| {
                    el.rounded_tr(rounding).rounded_br(rounding)
                })
                .bg(linear_gradient(
                    90.,
                    linear_color_stop(colour_at(stops, piece.from), 0.),
                    linear_color_stop(colour_at(stops, piece.to), 1.),
                ))
        }))
}

/// Width of the flowing gradient layer, relative to the row.
const FLOW_WIDTH: f32 = 2.2;
/// One way of the flowing gradient (`9s ease-in-out infinite alternate`).
const FLOW_PERIOD: Duration = Duration::from_secs(9);
/// Steps a second of the flowing gradient. Every step renders the whole list
/// the row is in, and the gradient is too soft and slow to need more.
const FLOW_FPS: u64 = 10;

/// There and back, on a clock all rows share: however many flow in a list,
/// they step at the same instants.
fn flow_animation() -> Animation {
    let cycle = FLOW_PERIOD * 2;
    Animation::new(cycle)
        .repeat_synced()
        .with_steps((cycle.as_secs() * FLOW_FPS) as usize)
}

/// Whether the gradient moves now: a window in the background does no redraws.
/// It is drawn again when it becomes active, and flows on from there.
fn flows(flow: bool, window_active: bool) -> bool {
    flow && window_active
}

/// The background gradient of a nameplate.
#[derive(IntoElement)]
struct NameplateGradient {
    /// Names the animation.
    id: ElementId,
    colours: [Hsla; 3],
    flow: bool,
    rounding: Pixels,
}

impl RenderOnce for NameplateGradient {
    fn render(self, window: &mut Window, _: &mut App) -> impl IntoElement {
        let Self {
            id,
            colours,
            flow,
            rounding,
        } = self;
        if !flows(flow, window.is_window_active()) {
            return gradient_row(colours, None, rounding).into_any_element();
        }
        h_flex()
            .absolute()
            .inset_0()
            .with_animation(id, flow_animation(), move |row, delta| {
                row.child(gradient_row(colours, Some(delta), rounding))
            })
            .into_any_element()
    }
}

fn flow_offset(delta: f32) -> f32 {
    let delta = delta.clamp(0., 1.);
    let way = if delta < 0.5 {
        delta * 2.
    } else {
        2. - delta * 2.
    };
    ease_in_out(way) * 0.545 * FLOW_WIDTH
}

/// The nameplate behind a row, filling it. Put it first in a `.relative()`
/// row with `.overflow_hidden()`; `surface` is the colour the row sits on,
/// which keeps the name on the left readable. GPUI clips to rectangles
/// only, so every layer, the picture included, gets the row's `rounding`
/// itself. `view` is the view the row is in, redrawn once a picture arrives.
pub fn nameplate_backdrop(
    layers: &NameplateLayers,
    surface: Hsla,
    rounding: Pixels,
    view: EntityId,
    cx: &mut App,
) -> AnyElement {
    let colours: Option<AnyElement> = match &layers.background {
        Some(NameplateBackground::Gradient(stops)) => {
            let gradient = NameplateGradient {
                id: ElementId::Name(format!("nameplate-flow-{}", stops.join("")).into()),
                colours: stops.map(|stop| parse_color(stop).unwrap_or(surface)),
                flow: layers.flow,
                rounding,
            };
            Some(gradient.into_any_element())
        }
        Some(NameplateBackground::Wash(color)) => parse_color(color).map(|color| {
            h_flex()
                .absolute()
                .inset_0()
                .rounded(rounding)
                .bg(color.opacity(0.45))
                .into_any_element()
        }),
        None => None,
    };
    // The video plays over its poster: the poster shows while it loads, when
    // it fails, over budget, with reduced motion and in the background.
    let playing = layers
        .video
        .as_deref()
        .and_then(|mxc| nameplate_video::frame(mxc, cx));
    let media = match playing {
        Some(frame) => Some(frame),
        None => layers
            .image
            .as_deref()
            .and_then(|mxc| picture(mxc, decor_prefs(cx).animate_nameplates, view, cx)),
    }
    .map(|picture| positioned_image(picture, layers.image_pos, rounding));
    let watch = layers.video.as_deref().map(nameplate_video::watch);
    let (fade, veil) = match layers.fit {
        // In from the right: the name keeps the plain row colour.
        NameplateFit::Fade => (
            Some(
                div()
                    .absolute()
                    .inset_0()
                    .rounded(rounding)
                    .bg(linear_gradient(
                        90.,
                        linear_color_stop(surface, 0.),
                        linear_color_stop(surface.opacity(0.), 1.),
                    )),
            ),
            0.18,
        ),
        NameplateFit::Full => (None, 0.58),
    };
    div()
        .absolute()
        .inset_0()
        .overflow_hidden()
        .rounded(rounding)
        .children(colours)
        .children(media)
        .children(watch)
        .children(fade)
        .child(
            div()
                .absolute()
                .inset_0()
                .rounded(rounding)
                .bg(surface.opacity(veil)),
        )
        .into_any_element()
}

// ---------------------------------------------------------------------------
// Frames
// ---------------------------------------------------------------------------

/// The card's corner radius (`rounded_lg`).
const CARD_RADIUS: Pixels = px(8.);

fn colour(hex: u32) -> Hsla {
    rgb(hex).into()
}

fn colour_a(hex: u32) -> Hsla {
    rgba(hex).into()
}

/// A box over the card's own box, grown by `grow` pixels on every side.
fn around(pixels: FramePixels, grow: f32) -> Div {
    div()
        .absolute()
        .top(px(pixels.top - grow))
        .bottom(px(pixels.bottom - grow))
        .left(px(pixels.side - grow))
        .right(px(pixels.side - grow))
}

fn glow(color: Hsla, blur: f32, spread: f32) -> BoxShadow {
    BoxShadow::new(px(0.), px(0.), color)
        .blur_radius(px(blur))
        .spread_radius(px(spread))
}

fn preset_layers(
    preset: FramePreset,
    pixels: FramePixels,
    width: f32,
) -> (Vec<AnyElement>, Vec<AnyElement>) {
    let card = CARD_RADIUS;
    let out = |fraction: f32| width * fraction;
    match preset {
        FramePreset::Glow => (
            vec![
                around(pixels, 0.)
                    .rounded(card)
                    .shadow(vec![
                        glow(colour_a(0xd6c8fff2), 0., 1.5),
                        glow(colour_a(0x966effbf), 10., 2.),
                        glow(colour_a(0x6e50ff59), 24., 6.),
                    ])
                    .into_any_element(),
            ],
            vec![],
        ),
        FramePreset::Gold => (
            vec![
                around(pixels, out(0.017))
                    .rounded(card + px(out(0.017)))
                    .shadow(vec![
                        BoxShadow::new(px(0.), px(2.), colour_a(0x00000059)).blur_radius(px(10.)),
                    ])
                    .into_any_element(),
            ],
            vec![
                around(pixels, out(0.017))
                    .rounded(card + px(out(0.017)))
                    .border_2()
                    .border_color(colour(0xe9c766))
                    .shadow(vec![
                        BoxShadow::new(px(0.), px(0.), colour(0x6b4a12))
                            .spread_radius(px(1.))
                            .inset(),
                        BoxShadow::new(px(0.), px(0.), colour(0xf6dc8f))
                            .spread_radius(px(2.))
                            .inset(),
                    ])
                    .into_any_element(),
                around(pixels, 0.)
                    .rounded(card)
                    .border(px(1.5))
                    .border_color(colour(0xe9c766))
                    .into_any_element(),
            ],
        ),
        FramePreset::Neon => (
            vec![
                around(pixels, out(0.02))
                    .rounded(card + px(out(0.02)))
                    .shadow(vec![
                        glow(colour(0xff4fd8), 8., 0.),
                        glow(colour_a(0xff4fd899), 18., 0.),
                    ])
                    .into_any_element(),
                around(pixels, 0.)
                    .rounded(card)
                    .shadow(vec![glow(colour_a(0x3ff2ff99), 10., 0.)])
                    .into_any_element(),
            ],
            vec![
                around(pixels, out(0.02))
                    .rounded(card + px(out(0.02)))
                    .border_2()
                    .border_color(colour(0xff4fd8))
                    .into_any_element(),
                around(pixels, 0.)
                    .rounded(card)
                    .border(px(1.5))
                    .border_color(colour(0x3ff2ff))
                    .into_any_element(),
            ],
        ),
        FramePreset::Pixel => (
            vec![
                around(pixels, out(0.0233))
                    .bg(colour(0x1d2033))
                    .border(px(6.))
                    .border_color(colour(0x8bd450))
                    .into_any_element(),
            ],
            vec![],
        ),
        FramePreset::Vines => {
            let corner = |source: &'static str| {
                img(source)
                    .absolute()
                    .w(px(width * 0.5))
                    .h(px(width * 0.5 * 400. / 600.))
            };
            (
                vec![],
                vec![
                    corner(VINE_CORNER)
                        .left(px(pixels.side - out(0.0467)))
                        .top(px(pixels.top - out(0.0917)))
                        .into_any_element(),
                    corner(VINE_CORNER_FLIPPED)
                        .right(px(pixels.side - out(0.0467)))
                        .bottom(px(pixels.bottom - out(0.0917)))
                        .into_any_element(),
                ],
            )
        }
    }
}

/// An uploaded frame picture over the card and its overhangs.
fn frame_layer(ix: usize, layer: &FrameLayer, view: EntityId, cx: &mut App) -> Option<AnyElement> {
    let source = media_cache::layer(&MediaSourceRef::Plain(layer.mxc.clone()), Some(view), cx)?;
    // The id lets an animated layer step through its frames.
    let picture = img(source)
        .id(ElementId::named_usize("frame-picture", ix))
        .w_full();
    let lane = div()
        .id(ElementId::named_usize("frame-layer", ix))
        .absolute()
        .inset_0()
        .flex()
        .flex_col();
    Some(
        match layer.anchor {
            FrameAnchor::Fill => lane.child(picture.h_full().object_fit(ObjectFit::Fill)),
            FrameAnchor::Top => lane.justify_start().child(picture),
            FrameAnchor::Bottom => lane.justify_end().child(picture),
            FrameAnchor::Center => lane.justify_center().child(picture),
        }
        .into_any_element(),
    )
}

/// The card with its frame around it: the frame sticks out over the card's
/// edges, so this box is larger than the card by the overhangs.
pub fn framed(
    card: AnyElement,
    frame: &ProfileFrame,
    width: f32,
    view: EntityId,
    cx: &mut App,
) -> AnyElement {
    let pixels = frame_pixels(frame.geometry(), width);
    let (back, front) = match frame {
        ProfileFrame::Preset(preset) => preset_layers(*preset, pixels, width),
        ProfileFrame::Layers { layers, .. } => {
            let mut back = Vec::new();
            let mut front = Vec::new();
            for (ix, layer) in layers.iter().enumerate() {
                if let Some(element) = frame_layer(ix, layer, view, cx) {
                    match layer.order {
                        FrameOrder::Back => back.push(element),
                        FrameOrder::Front => front.push(element),
                    }
                }
            }
            (back, front)
        }
    };
    div()
        .relative()
        .flex_none()
        .pt(px(pixels.top))
        .pb(px(pixels.bottom))
        .px(px(pixels.side))
        .children(back)
        .child(card)
        .children(front)
        .into_any_element()
}

/// The extra room a frame needs around a card `width` wide.
pub fn frame_room(frame: Option<&ProfileFrame>, width: f32) -> FramePixels {
    match frame {
        Some(frame) => frame_pixels(frame.geometry(), width),
        None => FramePixels {
            top: 0.,
            bottom: 0.,
            side: 0.,
        },
    }
}

// ---------------------------------------------------------------------------
// Effects
// ---------------------------------------------------------------------------

fn tints(preset: EffectPreset) -> &'static [u32] {
    match preset {
        EffectPreset::Sparkles => &[0xffe9a8ff, 0xc9b8ffff, 0x9fe8ffff],
        EffectPreset::Petals => &[0xff8fb4ff, 0xff6f9fff, 0xf7a8c8ff],
        EffectPreset::Embers => &[0xff9d3cff, 0xffb347ff, 0xff6a2bff],
        EffectPreset::Snow => &[0xffffffd9],
        EffectPreset::Hearts => &[0xff6f9fd9],
        EffectPreset::Aurora => &[0x5affbe80, 0x6ea0ff73, 0xc878ff66],
    }
}

/// The phase of a particle `delta` (0..1) into the animation, shifted by its
/// negative delay so every particle is somewhere when the card opens.
fn phase(particle: &EffectParticle, delta: f32) -> f32 {
    let offset = if particle.duration > 0. {
        (-particle.delay / particle.duration) as f32
    } else {
        0.
    };
    (delta + offset).rem_euclid(1.)
}

/// Up and down: 0 → 1 → 0 over one phase.
fn pulse(phase: f32) -> f32 {
    1. - (phase * 2. - 1.).abs()
}

fn particle(preset: EffectPreset, ix: usize, p: EffectParticle, animate: bool) -> AnyElement {
    let tones = tints(preset);
    let tint: Hsla = rgba(tones[(p.tone * tones.len() as f64) as usize % tones.len()]).into();
    let size = p.size as f32;
    let drift = p.drift as f32;
    let left = relative(p.x as f32 / 100.);
    let id = ElementId::named_usize(SharedString::from(format!("fx-{}", preset.id())), ix);
    let base = div().absolute().left(left);
    let draw = move |el: Div, at: f32| -> Div {
        match preset {
            EffectPreset::Sparkles => {
                let grow = pulse(at);
                let side = size * (0.2 + 0.8 * grow);
                el.top(relative(p.y as f32 / 100.))
                    .ml(px(-side / 2.))
                    .size(px(side))
                    .opacity(grow)
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(side))
                    .line_height(px(side))
                    .text_color(tint)
                    .child("✦")
            }
            EffectPreset::Aurora => el
                .top(relative(-0.08))
                .left(relative(
                    ((p.x - p.size / 2.) / 100.) as f32 + 0.18 * (pulse(at) * 2. - 1.),
                ))
                .w(relative(p.size as f32 / 100.))
                .h(relative(0.46))
                .rounded_full()
                .opacity(0.35 + 0.4 * pulse(at))
                .bg(linear_gradient(
                    180.,
                    linear_color_stop(tint, 0.),
                    linear_color_stop(tint.opacity(0.), 1.),
                )),
            _ => {
                let travel = if matches!(preset, EffectPreset::Petals | EffectPreset::Snow) {
                    -0.12 + 1.16 * at
                } else {
                    1.04 - 1.16 * at
                };
                // Sideways sway, three times per pass.
                let sway = ((at * 3.).fract() * std::f32::consts::TAU).sin() * drift;
                let el = el.top(relative(travel)).ml(px(sway - size / 2.));
                match preset {
                    EffectPreset::Petals => el
                        .w(px(size))
                        .h(px(size * 0.7))
                        .rounded_tl(px(size * 0.8))
                        .rounded_br(px(size * 0.8))
                        .opacity(0.9)
                        .bg(linear_gradient(
                            135.,
                            linear_color_stop(colour(0xffd1e1), 0.),
                            linear_color_stop(tint, 1.),
                        )),
                    EffectPreset::Embers => {
                        let flicker = if (at * 3.).fract() < 0.15 {
                            (at * 3.).fract() / 0.15
                        } else {
                            1. - 0.2 * ((at * 3.).fract() - 0.15) / 0.85
                        };
                        el.size(px(size * 1.5))
                            .rounded_full()
                            .opacity(flicker)
                            .bg(tint)
                            .shadow(vec![glow(tint.opacity(0.6), size * 1.5, 0.)])
                    }
                    EffectPreset::Snow => el.size(px(size)).rounded_full().bg(tint),
                    _ => el
                        .size(px(size))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(size))
                        .line_height(px(size))
                        .text_color(tint)
                        .child("♥"),
                }
            }
        }
    };
    let start = phase(&p, 0.);
    if !animate {
        return draw(base, start).into_any_element();
    }
    motion::repeating(
        base,
        id,
        Animation::new(Duration::from_secs_f64(p.duration.max(0.5)))
            .repeat()
            .with_max_fps(30.),
        move |el, delta| {
            let at = phase(&p, delta);
            draw(
                el,
                if preset == EffectPreset::Aurora {
                    ease_in_out(at)
                } else {
                    at
                },
            )
        },
    )
    .into_any_element()
}

/// What an effect draws now, and in how many ms that changes (uploaded
/// layers come and go on their own timing).
pub struct EffectOverlay {
    pub element: AnyElement,
    pub next_change_in: Option<f64>,
}

/// The effect over a card `width` wide, `elapsed_ms` after it opened.
/// Clicks go through it.
pub fn effect_overlay(
    effect: &ProfileEffect,
    width: f32,
    elapsed_ms: f64,
    view: EntityId,
    cx: &mut App,
) -> EffectOverlay {
    let animate = decor_prefs(cx).effects;
    let overlay = div()
        .absolute()
        .inset_0()
        .overflow_hidden()
        .rounded(CARD_RADIUS);
    match effect {
        ProfileEffect::Preset(preset) => EffectOverlay {
            element: overlay
                .children(
                    preset_particles(*preset)
                        .into_iter()
                        .enumerate()
                        .map(|(ix, p)| particle(*preset, ix, p, animate)),
                )
                .into_any_element(),
            next_change_in: None,
        },
        ProfileEffect::Layers { layers, still_mxc } => {
            if !animate {
                // A still picture over the whole reference box, else the
                // layers as they are.
                let still = still_mxc
                    .as_deref()
                    .and_then(|mxc| images::banner(mxc, Some(view), cx))
                    .map(|still| {
                        img(still)
                            .absolute()
                            .top_0()
                            .left_0()
                            .w(px(width))
                            .h(px(width * 880. / 450.))
                            .into_any_element()
                    });
                let element = match still {
                    Some(still) => overlay.child(still),
                    None => overlay.children(
                        layers
                            .iter()
                            .enumerate()
                            .filter_map(|(ix, layer)| effect_layer(ix, 0, layer, width, view, cx)),
                    ),
                };
                return EffectOverlay {
                    element: element.into_any_element(),
                    next_change_in: None,
                };
            }
            let mut next: Option<f64> = None;
            let mut shown = Vec::new();
            for (ix, layer) in layers.iter().enumerate() {
                let state = layer_state_at(layer, elapsed_ms);
                if let Some(change) = state.next_change_in {
                    next = Some(next.map_or(change, |n| n.min(change)));
                }
                if state.visible
                    && let Some(element) = effect_layer(ix, state.cycle, layer, width, view, cx)
                {
                    shown.push(element);
                }
            }
            EffectOverlay {
                element: overlay.children(shown).into_any_element(),
                next_change_in: next,
            }
        }
    }
}

/// One uploaded layer; a new `cycle` starts the picture from its first frame.
fn effect_layer(
    ix: usize,
    cycle: u64,
    layer: &EffectLayer,
    width: f32,
    view: EntityId,
    cx: &mut App,
) -> Option<AnyElement> {
    let source = media_cache::layer(&MediaSourceRef::Plain(layer.mxc.clone()), Some(view), cx)?;
    let [x, y, w, h] = effect_layer_rect(layer, width);
    Some(
        div()
            .id(ElementId::Name(format!("effect-layer-{ix}-{cycle}").into()))
            .absolute()
            .left(px(x))
            .top(px(y))
            .w(px(w))
            .h(px(h))
            .child(img(source).size_full().object_fit(ObjectFit::Contain))
            .into_any_element(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_still_gradient_is_two_halves_meeting_at_the_middle_colour() {
        assert_eq!(gradient_window(None), (0., 1.));
        let pieces = gradient_pieces(0., 1.);
        assert_eq!(pieces.len(), 2);
        assert_eq!(
            (pieces[0].share, pieces[0].from, pieces[0].to),
            (0.5, 0., 0.5)
        );
        assert_eq!(
            (pieces[1].share, pieces[1].from, pieces[1].to),
            (0.5, 0.5, 1.)
        );
    }

    #[test]
    fn a_flowing_window_shows_one_piece_or_splits_at_the_middle_colour() {
        // At the start of the flow the row shows the first 1/2.2 of the layer.
        let (from, to) = gradient_window(Some(0.));
        assert_eq!(from, 0.);
        assert!((to - 1. / FLOW_WIDTH).abs() < 0.0001);
        // That is only the first half (first to middle colour).
        assert_eq!(gradient_pieces(from, to).len(), 1);
        // On the way it splits at the middle colour.
        let (from, to) = gradient_window(Some(0.25));
        let pieces = gradient_pieces(from, to);
        assert_eq!(pieces.len(), 2);
        assert!((pieces[0].share + pieces[1].share - 1.).abs() < 0.0001);
        // At the far end it only shows the last colours.
        let (from, to) = gradient_window(Some(0.5));
        let pieces = gradient_pieces(from, to);
        assert_eq!(pieces.len(), 1);
        assert!((to - 1.).abs() < 0.001 && pieces[0].from > 0.5);
        // A window inside one half is a single piece.
        assert_eq!(gradient_pieces(0.1, 0.4).len(), 1);
        assert_eq!(gradient_pieces(0.6, 0.9).len(), 1);
        // One that starts at the middle colour too.
        assert_eq!(gradient_pieces(0.5, 0.9).len(), 1);
    }

    #[test]
    fn the_pieces_of_every_window_fill_the_row() {
        for step in 0..=20 {
            let (from, to) = gradient_window(Some(step as f32 / 20.));
            let share: f32 = gradient_pieces(from, to).iter().map(|p| p.share).sum();
            assert!((share - 1.).abs() < 0.0001, "{step}: {share}");
        }
    }

    #[test]
    fn the_gradient_runs_through_its_three_colours() {
        let stops = [rgb(0xff0000), rgb(0x00ff00), rgb(0x0000ff)].map(Hsla::from);
        let at = |t| colour_at(stops, t).to_rgb();
        assert!((at(0.).r - 1.).abs() < 0.01 && at(0.).g < 0.01);
        assert!((at(0.5).g - 1.).abs() < 0.01 && at(0.5).r < 0.01);
        assert!((at(1.).b - 1.).abs() < 0.01);
        // Halfway between the first two.
        assert!((at(0.25).r - 0.5).abs() < 0.02 && (at(0.25).g - 0.5).abs() < 0.02);
    }

    #[test]
    fn the_gradient_flows_only_when_set_and_in_the_active_window() {
        assert!(flows(true, true));
        assert!(!flows(true, false));
        assert!(!flows(false, true));
        assert!(!flows(false, false));
    }

    #[test]
    fn all_rows_step_together_ten_times_a_second() {
        let animation = flow_animation();
        assert!(animation.synced && !animation.oneshot);
        let steps = animation.steps.expect("stepped").get() as u32;
        assert_eq!(animation.duration, FLOW_PERIOD * 2);
        assert_eq!(animation.duration / steps, Duration::from_millis(100));
    }

    #[test]
    fn the_flowing_gradient_goes_there_and_back() {
        assert_eq!(flow_offset(0.), 0.);
        assert_eq!(flow_offset(1.), 0.);
        // Halfway through the cycle it is at the far end: 54.5 % of the
        // 220 % layer, 1.2 rows.
        assert!((flow_offset(0.5) - 1.199).abs() < 0.001);
        // Both ways take the same path.
        assert!((flow_offset(0.2) - flow_offset(0.8)).abs() < 0.0001);
        assert!(flow_offset(0.2) < flow_offset(0.4));
        // The layer never shows its end: 1.2 + 1 row ≤ 2.2.
        for step in 0..=100 {
            assert!(flow_offset(step as f32 / 100.) + 1. <= FLOW_WIDTH + 0.001);
        }
    }
}
