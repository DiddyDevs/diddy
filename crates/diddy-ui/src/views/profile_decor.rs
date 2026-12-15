//! Nameplates behind member and DM rows, and the frame and effect of a
//! profile card. The rules (what is drawn, sizes, timing, particles) are in
//! `diddy_core::profile_decor`; this only draws them.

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
    Animation, AnimationExt as _, AnyElement, App, BoxShadow, Div, ElementId, Hsla, ImageSource,
    ObjectFit, Pixels, SharedString, div, ease_in_out, linear_color_stop, linear_gradient, px,
    relative, rgb, rgba,
};

use crate::assets::{VINE_CORNER, VINE_CORNER_FLIPPED};
use crate::components::h_flex;
use crate::images;
use crate::media_cache;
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
    DecorPrefs {
        animate_nameplates: settings.show_nameplates,
        effects: settings.show_profile_effects,
        frames: settings.show_profile_frames,
    }
}

/// What a row of `profile` draws behind it, if anything.
pub fn nameplate_of(profile: Option<&UserProfile>, cx: &App) -> Option<NameplateLayers> {
    let plate = nameplate(profile.and_then(|p| p.diddy.as_ref()))?;
    resolve_nameplate(&plate, decor_prefs(cx).animate_nameplates)
}

fn picture(mxc: &str, animate: bool, cx: &mut App) -> Option<ImageSource> {
    if animate {
        // The whole file: a server's thumbnail of a GIF stands still, and
        // an animated PNG needs its frames split out to move.
        media_cache::moving_image(&MediaSourceRef::Plain(mxc.to_owned()), None, cx)
    } else {
        images::banner(mxc, None, cx).map(ImageSource::from)
    }
}

/// Width of the flowing gradient layer, relative to the row.
const FLOW_WIDTH: f32 = 2.2;
/// One way of the flowing gradient (`9s ease-in-out infinite alternate`).
const FLOW_PERIOD: Duration = Duration::from_secs(9);

/// How far the flowing layer is moved left, relative to the row, at `delta`
/// of a there-and-back cycle: eased out to 54.5 % of its own width (the same
/// travel as the old client's `background-position` 0 % to 100 %) and back.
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
/// which keeps the name on the left readable.
pub fn nameplate_backdrop(
    layers: &NameplateLayers,
    surface: Hsla,
    rounding: Pixels,
    cx: &mut App,
) -> AnyElement {
    let colours: Option<AnyElement> = match &layers.background {
        Some(NameplateBackground::Gradient(stops)) => {
            let [a, b, c] = stops.map(|stop| parse_color(stop).unwrap_or(surface));
            // GPUI gradients have two stops: two halves make the three.
            let gradient = h_flex()
                .absolute()
                .top_0()
                .bottom_0()
                .left_0()
                .child(div().flex_1().h_full().bg(linear_gradient(
                    90.,
                    linear_color_stop(a, 0.),
                    linear_color_stop(b, 1.),
                )))
                .child(div().flex_1().h_full().bg(linear_gradient(
                    90.,
                    linear_color_stop(b, 0.),
                    linear_color_stop(c, 1.),
                )));
            Some(if layers.flow {
                // The previous client's flowing gradient: a layer 220 % wide
                // that slides back and forth over the row.
                let id = ElementId::Name(format!("nameplate-flow-{}", stops.join("")).into());
                gradient
                    .w(relative(FLOW_WIDTH))
                    .with_animation(
                        id,
                        Animation::new(FLOW_PERIOD * 2).repeat().with_max_fps(30.),
                        |layer, delta| layer.left(relative(-flow_offset(delta))),
                    )
                    .into_any_element()
            } else {
                gradient.right_0().into_any_element()
            })
        }
        Some(NameplateBackground::Wash(color)) => parse_color(color).map(|color| {
            h_flex()
                .absolute()
                .inset_0()
                .bg(color.opacity(0.45))
                .into_any_element()
        }),
        None => None,
    };
    let media = layers
        .image
        .as_deref()
        .and_then(|mxc| {
            picture(mxc, decor_prefs(cx).animate_nameplates, cx).map(|source| (mxc, source))
        })
        .map(|(mxc, source)| {
            positioned_image(
                ElementId::Name(format!("nameplate-{mxc}").into()),
                source,
                layers.image_pos,
                cx,
            )
        });
    let (fade, veil) = match layers.fit {
        // In from the right: the name keeps the plain row colour.
        NameplateFit::Fade => (
            Some(div().absolute().inset_0().bg(linear_gradient(
                90.,
                linear_color_stop(surface, 0.),
                linear_color_stop(surface.opacity(0.), 1.),
            ))),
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
        .children(fade)
        .child(div().absolute().inset_0().bg(surface.opacity(veil)))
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

/// The built-in frames (the previous client's CSS drawings), back and front.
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
fn frame_layer(ix: usize, layer: &FrameLayer, cx: &mut App) -> Option<AnyElement> {
    let source = media_cache::image(
        &MediaSourceRef::Plain(layer.mxc.clone()),
        FetchFormat::File,
        None,
        cx,
    )?;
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
pub fn framed(card: AnyElement, frame: &ProfileFrame, width: f32, cx: &mut App) -> AnyElement {
    let pixels = frame_pixels(frame.geometry(), width);
    let (back, front) = match frame {
        ProfileFrame::Preset(preset) => preset_layers(*preset, pixels, width),
        ProfileFrame::Layers { layers, .. } => {
            let mut back = Vec::new();
            let mut front = Vec::new();
            for (ix, layer) in layers.iter().enumerate() {
                if let Some(element) = frame_layer(ix, layer, cx) {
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

/// How a preset's particles move.
#[derive(Clone, Copy, PartialEq)]
enum Track {
    Fixed,
    Fall,
    Rise,
}

fn track(preset: EffectPreset) -> Track {
    match preset {
        EffectPreset::Sparkles | EffectPreset::Aurora => Track::Fixed,
        EffectPreset::Petals | EffectPreset::Snow => Track::Fall,
        EffectPreset::Embers | EffectPreset::Hearts => Track::Rise,
    }
}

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
                let travel = if track(preset) == Track::Fall {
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
    base.with_animation(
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
                    .and_then(|mxc| images::banner(mxc, None, cx))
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
                            .filter_map(|(ix, layer)| effect_layer(ix, 0, layer, width, cx)),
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
                    && let Some(element) = effect_layer(ix, state.cycle, layer, width, cx)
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
    cx: &mut App,
) -> Option<AnyElement> {
    let source = media_cache::image(
        &MediaSourceRef::Plain(layer.mxc.clone()),
        FetchFormat::File,
        None,
        cx,
    )?;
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
