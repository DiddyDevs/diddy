//! Nameplates, profile effects and profile frames of a Diddy profile
//! (`nameplate`, `effect`, `frame`): read from the profile's passthrough
//! keys, so the stored content stays exactly as the owner's client wrote it.
//! Mirrors the previous client's `nameplate.ts`, `profileEffect.ts`,
//! `profileFrame.ts` and `sanitize.ts`. Every value comes from other users:
//! only preset ids from the fixed lists survive, media must be `mxc://` and
//! numbers are clamped.

mod pack;
pub use pack::{Decorations, NameplateEdit, Slot};

use serde_json::{Map, Value};

use crate::profile::{DiddyProfile, ImagePos, safe_color, safe_mxc};

// ---------------------------------------------------------------------------
// Nameplates
// ---------------------------------------------------------------------------

/// A built-in nameplate gradient (original Diddy colours).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NameplatePreset {
    pub id: &'static str,
    pub label: &'static str,
    pub stops: [&'static str; 3],
}

pub const NAMEPLATE_PRESETS: [NameplatePreset; 10] = [
    NameplatePreset {
        id: "aurora",
        label: "Aurora",
        stops: ["#1fa2ff", "#12d8fa", "#a6ffcb"],
    },
    NameplatePreset {
        id: "sunset",
        label: "Sunset",
        stops: ["#ff5f6d", "#ff9966", "#ffc371"],
    },
    NameplatePreset {
        id: "ocean",
        label: "Ocean",
        stops: ["#1a2a6c", "#2c5fa8", "#3ab0d8"],
    },
    NameplatePreset {
        id: "forest",
        label: "Forest",
        stops: ["#134e5e", "#3f8f6b", "#9bd27a"],
    },
    NameplatePreset {
        id: "ember",
        label: "Ember",
        stops: ["#8e1b2b", "#e2462f", "#f8b500"],
    },
    NameplatePreset {
        id: "lavender",
        label: "Lavender",
        stops: ["#6a3fd0", "#b06ee8", "#f0c6ff"],
    },
    NameplatePreset {
        id: "candy",
        label: "Candy",
        stops: ["#ff6fd8", "#a259ff", "#4f3ee0"],
    },
    NameplatePreset {
        id: "mint",
        label: "Mint",
        stops: ["#00a693", "#4cc9a4", "#b5e88a"],
    },
    NameplatePreset {
        id: "midnight",
        label: "Midnight",
        stops: ["#1c1d2b", "#3b3f72", "#7b6cf6"],
    },
    NameplatePreset {
        id: "gold",
        label: "Gold",
        stops: ["#8a6418", "#d4a537", "#f7e08a"],
    },
];

fn nameplate_preset(id: &str) -> Option<&'static NameplatePreset> {
    NAMEPLATE_PRESETS.iter().find(|preset| preset.id == id)
}

/// How a nameplate sits in its row: fading in from the right (the name on
/// the left stays on the plain row), or over the whole row behind a veil.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NameplateFit {
    #[default]
    Fade,
    Full,
}

/// `nameplate`: the background of the owner's member and DM rows.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Nameplate {
    /// Colour wash; a preset wins over it.
    pub color: Option<String>,
    pub preset: Option<&'static NameplatePreset>,
    /// The preset gradient slowly moves.
    pub flow: bool,
    /// Picture (also GIF); with a video its poster.
    pub image_mxc: Option<String>,
    /// Short looping video (WebM / MP4).
    pub video_mxc: Option<String>,
    pub image_pos: Option<ImagePos>,
    pub fit: NameplateFit,
}

fn parse_image_pos(raw: &Value) -> Option<ImagePos> {
    let raw = raw.as_object()?;
    let num = |key: &str| raw.get(key)?.as_f64().filter(|n| n.is_finite());
    Some(ImagePos {
        x: num("x")?.clamp(0., 100.),
        y: num("y")?.clamp(0., 100.),
        zoom: num("zoom")?.clamp(1., 3.),
    })
}

fn mxc(raw: &Map<String, Value>, key: &str) -> Option<String> {
    raw.get(key).and_then(Value::as_str).and_then(safe_mxc)
}

/// `sanitizeNameplate`: only known presets and mxc media survive; `None`
/// when nothing is left to draw.
pub fn parse_nameplate(raw: &Value) -> Option<Nameplate> {
    let raw = raw.as_object()?;
    let preset = raw
        .get("preset")
        .and_then(Value::as_str)
        .and_then(nameplate_preset);
    let image_mxc = mxc(raw, "imageMxc");
    let video_mxc = mxc(raw, "videoMxc");
    let plate = Nameplate {
        color: raw
            .get("color")
            .and_then(Value::as_str)
            .and_then(safe_color),
        preset,
        flow: preset.is_some() && raw.get("flow") == Some(&Value::Bool(true)),
        image_pos: (image_mxc.is_some() || video_mxc.is_some())
            .then(|| raw.get("imagePos").and_then(parse_image_pos))
            .flatten(),
        image_mxc,
        video_mxc,
        fit: if raw.get("fit").and_then(Value::as_str) == Some("full") {
            NameplateFit::Full
        } else {
            NameplateFit::Fade
        },
    };
    (plate.color.is_some()
        || plate.preset.is_some()
        || plate.image_mxc.is_some()
        || plate.video_mxc.is_some())
    .then_some(plate)
}

/// The nameplate of a profile, if it has one.
pub fn nameplate(profile: Option<&DiddyProfile>) -> Option<Nameplate> {
    parse_nameplate(profile?.extra.get("nameplate")?)
}

/// The colour layer of a nameplate.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NameplateBackground {
    /// A preset's gradient, left to right.
    Gradient(&'static [&'static str; 3]),
    /// The owner's colour, at 45 %.
    Wash(String),
}

/// What a row draws for a nameplate.
#[derive(Clone, Debug, PartialEq)]
pub struct NameplateLayers {
    pub fit: NameplateFit,
    pub background: Option<NameplateBackground>,
    /// The gradient moves (only where the viewer allows animation).
    pub flow: bool,
    /// The picture to draw over the background; with a `video` its poster,
    /// which stands in whenever the video does not play.
    pub image: Option<String>,
    /// The looping video to play over the background instead of the picture.
    /// Only set where the viewer allows animation, like `flow`.
    pub video: Option<String>,
    pub image_pos: Option<ImagePos>,
}

/// `resolveNameplate`. A video nameplate keeps its video where the viewer
/// allows animation; where nothing may move it shows its poster picture, or
/// only its colours when it has none, as the previous client does.
pub fn resolve_nameplate(plate: &Nameplate, animate: bool) -> Option<NameplateLayers> {
    let background = match (plate.preset, &plate.color) {
        (Some(preset), _) => Some(NameplateBackground::Gradient(&preset.stops)),
        (None, Some(color)) => Some(NameplateBackground::Wash(color.clone())),
        (None, None) => None,
    };
    let layers = NameplateLayers {
        fit: plate.fit,
        flow: plate.preset.is_some() && plate.flow && animate,
        background,
        image: plate.image_mxc.clone(),
        video: plate.video_mxc.clone().filter(|_| animate),
        image_pos: plate.image_pos,
    };
    (layers.background.is_some() || layers.image.is_some() || layers.video.is_some())
        .then_some(layers)
}

// ---------------------------------------------------------------------------
// Frames
// ---------------------------------------------------------------------------

pub const MAX_FRAME_LAYERS: usize = 4;
pub const MAX_FRAME_OVERFLOW: f64 = 400.;
pub const MIN_FRAME_INNER_WIDTH: f64 = 300.;
pub const MAX_FRAME_INNER_WIDTH: f64 = 2000.;
pub const DEFAULT_FRAME_INNER_WIDTH: f64 = 1200.;

/// Size of a frame, in the units of its pictures: the card is `inner_width`
/// wide, the frame sticks out over its edges by the overflows.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FrameGeometry {
    pub inner_width: f64,
    pub overflow_top: f64,
    pub overflow_bottom: f64,
    pub overflow_horizontal: f64,
}

/// A built-in frame, drawn by the client.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FramePreset {
    Glow,
    Gold,
    Vines,
    Neon,
    Pixel,
}

impl FramePreset {
    fn parse(id: &str) -> Option<Self> {
        Some(match id {
            "glow" => Self::Glow,
            "gold" => Self::Gold,
            "vines" => Self::Vines,
            "neon" => Self::Neon,
            "pixel" => Self::Pixel,
            _ => return None,
        })
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Glow => "Soft glow",
            Self::Gold => "Gold",
            Self::Vines => "Vines",
            Self::Neon => "Neon",
            Self::Pixel => "Pixel",
        }
    }

    pub fn geometry(self) -> FrameGeometry {
        let (top, bottom, side) = match self {
            Self::Glow => (40., 40., 40.),
            Self::Gold => (24., 24., 24.),
            Self::Vines => (110., 110., 56.),
            Self::Neon => (48., 48., 48.),
            Self::Pixel => (28., 28., 28.),
        };
        FrameGeometry {
            inner_width: DEFAULT_FRAME_INNER_WIDTH,
            overflow_top: top,
            overflow_bottom: bottom,
            overflow_horizontal: side,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub enum FrameOrder {
    #[default]
    Front,
    Back,
}

/// Which card edge a frame picture hangs on; `Fill` stretches it over the
/// card and its overhangs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub enum FrameAnchor {
    Top,
    Bottom,
    Center,
    #[default]
    Fill,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FrameLayer {
    pub mxc: String,
    pub order: FrameOrder,
    pub anchor: FrameAnchor,
}

/// `frame`: a decoration around the owner's profile card.
#[derive(Clone, Debug, PartialEq)]
pub enum ProfileFrame {
    Preset(FramePreset),
    Layers {
        layers: Vec<FrameLayer>,
        geometry: FrameGeometry,
    },
}

impl ProfileFrame {
    pub fn geometry(&self) -> FrameGeometry {
        match self {
            Self::Preset(preset) => preset.geometry(),
            Self::Layers { geometry, .. } => *geometry,
        }
    }
}

fn number(raw: &Map<String, Value>, camel: &str, snake: &str) -> Option<f64> {
    raw.get(camel)
        .or_else(|| raw.get(snake))
        .and_then(Value::as_f64)
        .filter(|n| n.is_finite())
}

/// `clampFrameGeometry`: reads the snake_case of frame packs and camelCase.
pub fn clamp_frame_geometry(raw: &Map<String, Value>) -> FrameGeometry {
    let overflow = |camel, snake| {
        number(raw, camel, snake)
            .unwrap_or(0.)
            .clamp(0., MAX_FRAME_OVERFLOW)
            .round()
    };
    FrameGeometry {
        inner_width: number(raw, "innerWidth", "inner_width")
            .unwrap_or(DEFAULT_FRAME_INNER_WIDTH)
            .clamp(MIN_FRAME_INNER_WIDTH, MAX_FRAME_INNER_WIDTH)
            .round(),
        overflow_top: overflow("overflowTop", "overflow_top"),
        overflow_bottom: overflow("overflowBottom", "overflow_bottom"),
        overflow_horizontal: overflow("overflowHorizontal", "overflow_horizontal"),
    }
}

/// `sanitizeProfileFrame`: up to four mxc layers with a known order and
/// anchor, else a known preset.
pub fn parse_frame(raw: &Value) -> Option<ProfileFrame> {
    let raw = raw.as_object()?;
    let layers: Vec<FrameLayer> = raw
        .get("layers")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .take(16)
        .filter_map(|layer| {
            let layer = layer.as_object()?;
            let mxc = mxc(layer, "mxc")?;
            let order = match layer.get("order").and_then(Value::as_str) {
                Some("back") => FrameOrder::Back,
                _ => FrameOrder::Front,
            };
            let anchor = match layer.get("anchor").and_then(Value::as_str) {
                Some("top") => FrameAnchor::Top,
                Some("bottom") => FrameAnchor::Bottom,
                Some("center") => FrameAnchor::Center,
                _ => FrameAnchor::Fill,
            };
            Some(FrameLayer { mxc, order, anchor })
        })
        .take(MAX_FRAME_LAYERS)
        .collect();
    if !layers.is_empty() {
        return Some(ProfileFrame::Layers {
            layers,
            geometry: clamp_frame_geometry(raw),
        });
    }
    raw.get("preset")
        .and_then(Value::as_str)
        .and_then(FramePreset::parse)
        .map(ProfileFrame::Preset)
}

/// The frame of a profile, if it has one.
pub fn profile_frame(profile: Option<&DiddyProfile>) -> Option<ProfileFrame> {
    parse_frame(profile?.extra.get("frame")?)
}

/// A frame in pixels on a card `card_width` wide.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FramePixels {
    pub top: f32,
    pub bottom: f32,
    pub side: f32,
}

/// `frameGeometry`: everything scales with the card, so a frame looks the
/// same on the popover and the large window.
pub fn frame_pixels(geometry: FrameGeometry, card_width: f32) -> FramePixels {
    let width = if card_width.is_finite() && card_width > 0. {
        f64::from(card_width)
    } else {
        0.
    };
    let scale = width / geometry.inner_width.max(MIN_FRAME_INNER_WIDTH);
    let px = |v: f64| ((v * scale * 100.).round() / 100.) as f32;
    FramePixels {
        top: px(geometry.overflow_top),
        bottom: px(geometry.overflow_bottom),
        side: px(geometry.overflow_horizontal),
    }
}

/// `fitCardWidth`: the card width that, with the frame's side overhangs,
/// fits into `available`.
pub fn fit_card_width(preferred: f32, available: f32, geometry: FrameGeometry) -> f32 {
    let side =
        (geometry.overflow_horizontal / geometry.inner_width.max(MIN_FRAME_INNER_WIDTH)) as f32;
    preferred.min(available / (1. + 2. * side)).max(0.)
}

// ---------------------------------------------------------------------------
// Effects
// ---------------------------------------------------------------------------

/// The reference box effect layers are placed in (the format of common
/// effect packs).
pub const EFFECT_REF_WIDTH: f64 = 450.;
pub const EFFECT_REF_HEIGHT: f64 = 880.;
pub const MAX_EFFECT_LAYERS: usize = 4;
pub const MIN_EFFECT_DURATION_MS: f64 = 250.;
pub const MAX_EFFECT_DURATION_MS: f64 = 30_000.;
pub const MAX_EFFECT_START_MS: f64 = 30_000.;
pub const MAX_EFFECT_LOOP_DELAY_MS: f64 = 60_000.;
pub const MAX_EFFECT_Z: f64 = 1000.;

/// A built-in effect, drawn by the client.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EffectPreset {
    Sparkles,
    Petals,
    Embers,
    Snow,
    Hearts,
    Aurora,
}

impl EffectPreset {
    fn parse(id: &str) -> Option<Self> {
        Some(match id {
            "sparkles" => Self::Sparkles,
            "petals" => Self::Petals,
            "embers" => Self::Embers,
            "snow" => Self::Snow,
            "hearts" => Self::Hearts,
            "aurora" => Self::Aurora,
            _ => return None,
        })
    }

    pub fn id(self) -> &'static str {
        match self {
            Self::Sparkles => "sparkles",
            Self::Petals => "petals",
            Self::Embers => "embers",
            Self::Snow => "snow",
            Self::Hearts => "hearts",
            Self::Aurora => "aurora",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Sparkles => "Sparkles",
            Self::Petals => "Petals",
            Self::Embers => "Embers",
            Self::Snow => "Snow",
            Self::Hearts => "Hearts",
            Self::Aurora => "Aurora",
        }
    }

    fn particle_count(self) -> usize {
        match self {
            Self::Sparkles | Self::Embers => 16,
            Self::Petals => 12,
            Self::Snow => 22,
            Self::Hearts => 10,
            Self::Aurora => 3,
        }
    }

    /// Seconds one particle takes, min and max.
    fn speed(self) -> (f64, f64) {
        match self {
            Self::Sparkles => (1.6, 3.2),
            Self::Petals => (7., 12.),
            Self::Embers => (4., 8.),
            Self::Snow => (8., 14.),
            Self::Hearts => (6., 10.),
            Self::Aurora => (10., 16.),
        }
    }

    /// Particle size in pixels, min and max.
    fn size(self) -> (f64, f64) {
        match self {
            Self::Sparkles => (9., 18.),
            Self::Petals => (9., 15.),
            Self::Embers => (2., 5.),
            Self::Snow => (2., 6.),
            Self::Hearts => (8., 14.),
            Self::Aurora => (60., 90.),
        }
    }
}

/// One uploaded layer of an effect: an animated picture in the reference
/// box, with its own timing.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EffectLayer {
    pub mxc: String,
    /// Ms after the card opened until the layer first shows.
    pub start: f64,
    /// Ms one play lasts; 0: the picture loops by itself.
    pub duration: f64,
    #[serde(rename = "loop")]
    pub looping: bool,
    pub loop_delay: f64,
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    pub z: f64,
}

/// `effect`: an animated overlay over the owner's profile card.
#[derive(Clone, Debug, PartialEq)]
pub enum ProfileEffect {
    Preset(EffectPreset),
    Layers {
        /// In stacking order, lowest first.
        layers: Vec<EffectLayer>,
        /// Shown where nothing may move.
        still_mxc: Option<String>,
    },
}

/// `clampLayerTiming`.
fn effect_layer(raw: &Map<String, Value>, mxc: String) -> EffectLayer {
    let pos = raw
        .get("position")
        .and_then(Value::as_object)
        .unwrap_or(raw);
    let num = |map: &Map<String, Value>, key: &str| {
        map.get(key)
            .and_then(Value::as_f64)
            .filter(|n| n.is_finite())
    };
    let either = |a: &str, b: &str| num(raw, a).or_else(|| num(raw, b));
    let duration = num(raw, "duration").unwrap_or(0.);
    EffectLayer {
        mxc,
        start: num(raw, "start")
            .unwrap_or(0.)
            .clamp(0., MAX_EFFECT_START_MS)
            .round(),
        duration: if duration <= 0. {
            0.
        } else {
            duration
                .clamp(MIN_EFFECT_DURATION_MS, MAX_EFFECT_DURATION_MS)
                .round()
        },
        looping: raw.get("loop") != Some(&Value::Bool(false)),
        loop_delay: num(raw, "loopDelay")
            .unwrap_or(0.)
            .clamp(0., MAX_EFFECT_LOOP_DELAY_MS)
            .round(),
        x: num(pos, "x")
            .unwrap_or(0.)
            .clamp(-EFFECT_REF_WIDTH, EFFECT_REF_WIDTH)
            .round(),
        y: num(pos, "y")
            .unwrap_or(0.)
            .clamp(-EFFECT_REF_HEIGHT, EFFECT_REF_HEIGHT)
            .round(),
        w: either("w", "width")
            .unwrap_or(EFFECT_REF_WIDTH)
            .clamp(1., EFFECT_REF_WIDTH * 2.)
            .round(),
        h: either("h", "height")
            .unwrap_or(EFFECT_REF_HEIGHT)
            .clamp(1., EFFECT_REF_HEIGHT * 2.)
            .round(),
        z: either("z", "zIndex")
            .unwrap_or(0.)
            .clamp(0., MAX_EFFECT_Z)
            .round(),
    }
}

/// `sanitizeProfileEffect`: up to four mxc layers with clamped timing and
/// box, else a known preset.
pub fn parse_effect(raw: &Value) -> Option<ProfileEffect> {
    let raw = raw.as_object()?;
    let mut layers: Vec<EffectLayer> = raw
        .get("layers")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .take(16)
        .filter_map(|layer| {
            let layer = layer.as_object()?;
            let mxc = mxc(layer, "mxc")?;
            Some(effect_layer(layer, mxc))
        })
        .take(MAX_EFFECT_LAYERS)
        .collect();
    if !layers.is_empty() {
        layers.sort_by(|a, b| a.z.total_cmp(&b.z));
        return Some(ProfileEffect::Layers {
            layers,
            still_mxc: mxc(raw, "stillMxc"),
        });
    }
    raw.get("preset")
        .and_then(Value::as_str)
        .and_then(EffectPreset::parse)
        .map(ProfileEffect::Preset)
}

/// The effect of a profile, if it has one.
pub fn profile_effect(profile: Option<&DiddyProfile>) -> Option<ProfileEffect> {
    parse_effect(profile?.extra.get("effect")?)
}

/// Where a layer is at some moment.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LayerState {
    pub visible: bool,
    /// Play number: when it changes the picture starts again.
    pub cycle: u64,
    /// Ms until the state changes next; `None`: never.
    pub next_change_in: Option<f64>,
}

/// `layerStateAt`: hidden until `start`, then shown for `duration`; a
/// looping layer pauses `loop_delay` and plays again, a single play goes
/// away. Duration 0: shown from `start` on and never restarted.
pub fn layer_state_at(layer: &EffectLayer, t: f64) -> LayerState {
    let elapsed = t - layer.start;
    if elapsed < 0. {
        return LayerState {
            visible: false,
            cycle: 0,
            next_change_in: Some(-elapsed),
        };
    }
    if layer.duration <= 0. {
        return LayerState {
            visible: true,
            cycle: 0,
            next_change_in: None,
        };
    }
    if !layer.looping {
        return if elapsed < layer.duration {
            LayerState {
                visible: true,
                cycle: 0,
                next_change_in: Some(layer.duration - elapsed),
            }
        } else {
            LayerState {
                visible: false,
                cycle: 0,
                next_change_in: None,
            }
        };
    }
    let period = (layer.duration + layer.loop_delay).max(MIN_EFFECT_DURATION_MS);
    let cycle = (elapsed / period).floor();
    let within = elapsed - cycle * period;
    if within < layer.duration {
        LayerState {
            visible: true,
            cycle: cycle as u64,
            next_change_in: Some(layer.duration - within),
        }
    } else {
        LayerState {
            visible: false,
            cycle: cycle as u64,
            next_change_in: Some(period - within),
        }
    }
}

/// Where a layer sits on a card `card_width` wide: left, top, width and
/// height in pixels. The reference box is scaled to the card's width and
/// starts at its top.
pub fn effect_layer_rect(layer: &EffectLayer, card_width: f32) -> [f32; 4] {
    let scale = f64::from(card_width.max(0.)) / EFFECT_REF_WIDTH;
    [layer.x, layer.y, layer.w, layer.h].map(|v| (v * scale) as f32)
}

/// A particle of a built-in effect.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EffectParticle {
    /// Position in percent of the card.
    pub x: f64,
    pub y: f64,
    /// Pixels.
    pub size: f64,
    /// Seconds; negative, so every particle is somewhere when the card opens.
    pub delay: f64,
    /// Seconds one pass takes.
    pub duration: f64,
    /// Pixels of sideways drift.
    pub drift: f64,
    /// Degrees of spin over one pass.
    pub spin: f64,
    /// 0..1, picks a colour variant.
    pub tone: f64,
}

/// mulberry32, so a preset always looks the same (and as in the previous
/// client).
struct Mulberry(u32);

impl Mulberry {
    fn next(&mut self) -> f64 {
        self.0 = self.0.wrapping_add(0x6d2b_79f5);
        let mut t = self.0;
        t = (t ^ (t >> 15)).wrapping_mul(t | 1);
        t ^= t.wrapping_add((t ^ (t >> 7)).wrapping_mul(t | 61));
        f64::from(t ^ (t >> 14)) / 4_294_967_296.
    }
}

fn seed_of(text: &str) -> u32 {
    text.encode_utf16().fold(2_166_136_261u32, |hash, unit| {
        (hash ^ u32::from(unit)).wrapping_mul(16_777_619)
    })
}

fn round_to(value: f64, places: i32) -> f64 {
    let factor = 10f64.powi(places);
    (value * factor).round() / factor
}

/// `presetParticles`: sparkles keep to the edges so the middle of the card
/// stays readable; the rest spread over the width.
pub fn preset_particles(preset: EffectPreset) -> Vec<EffectParticle> {
    let mut rnd = Mulberry(seed_of(preset.id()));
    let (min_speed, max_speed) = preset.speed();
    let (min_size, max_size) = preset.size();
    let count = preset.particle_count();
    (0..count)
        .map(|i| {
            let mut x = rnd.next() * 100.;
            if preset == EffectPreset::Sparkles {
                let band = rnd.next() * 22.;
                x = if i % 2 == 0 { 2. + band } else { 98. - band };
            }
            if preset == EffectPreset::Aurora {
                x = i as f64 / count as f64 * 100. + rnd.next() * 10.;
            }
            let duration = min_speed + rnd.next() * (max_speed - min_speed);
            EffectParticle {
                x: round_to(x, 1),
                y: round_to(rnd.next() * 100., 1),
                size: (min_size + rnd.next() * (max_size - min_size)).round(),
                delay: -round_to(rnd.next() * duration, 2),
                duration: round_to(duration, 2),
                drift: ((rnd.next() - 0.5) * 60.).round(),
                spin: ((rnd.next() - 0.5) * 720.).round(),
                tone: round_to(rnd.next(), 2),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn nameplates_keep_only_safe_parts() {
        let plate = parse_nameplate(&json!({
            "preset": "aurora",
            "flow": true,
            "color": "#ABC",
            "imageMxc": "mxc://example.org/abc",
            "videoMxc": "https://example.org/x.webm",
            "imagePos": { "x": 150, "y": 20, "zoom": 9 },
            "fit": "full",
        }))
        .unwrap();
        assert_eq!(plate.preset.unwrap().id, "aurora");
        assert!(plate.flow);
        assert_eq!(plate.color.as_deref(), Some("#aabbcc"));
        assert_eq!(plate.image_mxc.as_deref(), Some("mxc://example.org/abc"));
        assert_eq!(plate.video_mxc, None);
        let pos = plate.image_pos.unwrap();
        assert_eq!((pos.x, pos.zoom), (100., 3.));
        assert_eq!(plate.fit, NameplateFit::Full);

        // Unknown preset, no flow without a preset, nothing to draw.
        assert_eq!(
            parse_nameplate(&json!({ "preset": "x", "flow": true })),
            None
        );
        let wash = parse_nameplate(&json!({ "color": "#112233", "flow": true })).unwrap();
        assert!(!wash.flow);
        assert_eq!(wash.fit, NameplateFit::Fade);
        assert_eq!(parse_nameplate(&json!("aurora")), None);
    }

    #[test]
    fn nameplate_layers() {
        let plate = parse_nameplate(&json!({ "preset": "gold", "flow": true, "color": "#ff0000" }))
            .unwrap();
        let layers = resolve_nameplate(&plate, true).unwrap();
        assert_eq!(
            layers.background,
            Some(NameplateBackground::Gradient(&NAMEPLATE_PRESETS[9].stops))
        );
        assert!(layers.flow);
        assert!(!resolve_nameplate(&plate, false).unwrap().flow);

        let wash = parse_nameplate(&json!({ "color": "#ff0000" })).unwrap();
        assert_eq!(
            resolve_nameplate(&wash, true).unwrap().background,
            Some(NameplateBackground::Wash("#ff0000".into()))
        );
    }

    #[test]
    fn a_video_plays_where_animation_is_allowed() {
        // A video alone is drawn (its colours or nothing until it plays).
        let video = parse_nameplate(&json!({ "videoMxc": "mxc://a.b/c" })).unwrap();
        let layers = resolve_nameplate(&video, true).unwrap();
        assert_eq!(layers.video.as_deref(), Some("mxc://a.b/c"));
        assert_eq!(layers.image, None);
        // Where nothing may move it has nothing to show.
        assert_eq!(resolve_nameplate(&video, false), None);

        // With a poster, both stay: the poster stands in until the video
        // plays and whenever it cannot.
        let poster = parse_nameplate(&json!({
            "videoMxc": "mxc://a.b/c",
            "imageMxc": "mxc://a.b/poster",
        }))
        .unwrap();
        let layers = resolve_nameplate(&poster, true).unwrap();
        assert_eq!(layers.video.as_deref(), Some("mxc://a.b/c"));
        assert_eq!(layers.image.as_deref(), Some("mxc://a.b/poster"));
        // Without animation the poster alone is shown.
        let still = resolve_nameplate(&poster, false).unwrap();
        assert_eq!(still.video, None);
        assert_eq!(still.image.as_deref(), Some("mxc://a.b/poster"));

        // A colour behind a video nameplate stays either way.
        let colour = parse_nameplate(&json!({
            "videoMxc": "mxc://a.b/c",
            "color": "#112233",
        }))
        .unwrap();
        let still = resolve_nameplate(&colour, false).unwrap();
        assert_eq!(still.video, None);
        assert_eq!(
            still.background,
            Some(NameplateBackground::Wash("#112233".into()))
        );
    }

    #[test]
    fn frames() {
        assert_eq!(
            parse_frame(&json!({ "preset": "vines" })),
            Some(ProfileFrame::Preset(FramePreset::Vines))
        );
        assert_eq!(parse_frame(&json!({ "preset": "roses" })), None);

        let frame = parse_frame(&json!({
            "preset": "gold",
            "layers": [
                { "mxc": "mxc://a.b/one", "order": "back", "anchor": "top" },
                { "mxc": "nope" },
                { "mxc": "mxc://a.b/two", "order": "sideways", "anchor": "x" },
                { "mxc": "mxc://a.b/3" }, { "mxc": "mxc://a.b/4" }, { "mxc": "mxc://a.b/5" },
            ],
            "inner_width": 50,
            "overflowTop": 900,
            "overflow_horizontal": 60.4,
        }))
        .unwrap();
        let ProfileFrame::Layers { layers, geometry } = frame else {
            panic!("layers win over the preset");
        };
        assert_eq!(layers.len(), MAX_FRAME_LAYERS);
        assert_eq!(
            (layers[0].order, layers[0].anchor),
            (FrameOrder::Back, FrameAnchor::Top)
        );
        assert_eq!(
            (layers[1].order, layers[1].anchor),
            (FrameOrder::Front, FrameAnchor::Fill)
        );
        assert_eq!(geometry.inner_width, MIN_FRAME_INNER_WIDTH);
        assert_eq!(geometry.overflow_top, MAX_FRAME_OVERFLOW);
        assert_eq!(geometry.overflow_bottom, 0.);
        assert_eq!(geometry.overflow_horizontal, 60.);
    }

    #[test]
    fn frame_geometry_scales_with_the_card() {
        let vines = FramePreset::Vines.geometry();
        let pixels = frame_pixels(vines, 340.);
        assert_eq!(pixels.top, 31.17);
        assert_eq!(pixels.side, 15.87);
        assert_eq!(frame_pixels(vines, f32::NAN).top, 0.);
        // 1 + 2 * 56/1200 = 1.0933…
        assert_eq!(fit_card_width(600., 2000., vines), 600.);
        assert!((fit_card_width(600., 400., vines) - 365.85).abs() < 0.01);
    }

    #[test]
    fn effects() {
        assert_eq!(
            parse_effect(&json!({ "preset": "snow" })),
            Some(ProfileEffect::Preset(EffectPreset::Snow))
        );
        assert_eq!(parse_effect(&json!({ "preset": "fire" })), None);
        let effect = parse_effect(&json!({
            "layers": [
                { "mxc": "mxc://a.b/top", "z": 5, "duration": 10, "position": { "x": 9999, "y": 4 } },
                { "mxc": "mxc://a.b/low", "zIndex": 1, "loop": false, "width": 100, "start": -5 },
            ],
            "stillMxc": "mxc://a.b/still",
        }))
        .unwrap();
        let ProfileEffect::Layers { layers, still_mxc } = effect else {
            panic!("layers");
        };
        assert_eq!(still_mxc.as_deref(), Some("mxc://a.b/still"));
        assert_eq!(layers[0].mxc, "mxc://a.b/low");
        assert_eq!((layers[0].w, layers[0].h), (100., EFFECT_REF_HEIGHT));
        assert_eq!(layers[0].start, 0.);
        assert!(!layers[0].looping);
        assert_eq!(layers[1].duration, MIN_EFFECT_DURATION_MS);
        assert_eq!((layers[1].x, layers[1].y), (EFFECT_REF_WIDTH, 4.));
    }

    fn layer(start: f64, duration: f64, looping: bool, loop_delay: f64) -> EffectLayer {
        EffectLayer {
            mxc: "mxc://a.b/c".into(),
            start,
            duration,
            looping,
            loop_delay,
            x: 0.,
            y: 0.,
            w: EFFECT_REF_WIDTH,
            h: EFFECT_REF_HEIGHT,
            z: 0.,
        }
    }

    #[test]
    fn layer_timing() {
        let waiting = layer_state_at(&layer(500., 1000., true, 0.), 200.);
        assert!(!waiting.visible);
        assert_eq!(waiting.next_change_in, Some(300.));

        let forever = layer_state_at(&layer(0., 0., true, 0.), 99_999.);
        assert!(forever.visible);
        assert_eq!(forever.next_change_in, None);

        let once = layer(0., 1000., false, 0.);
        assert!(layer_state_at(&once, 500.).visible);
        assert_eq!(
            layer_state_at(&once, 1500.),
            LayerState {
                visible: false,
                cycle: 0,
                next_change_in: None
            }
        );

        let looping = layer(0., 1000., true, 500.);
        let paused = layer_state_at(&looping, 1200.);
        assert!(!paused.visible);
        assert_eq!(paused.next_change_in, Some(300.));
        let again = layer_state_at(&looping, 1600.);
        assert!(again.visible);
        assert_eq!(again.cycle, 1);
    }

    #[test]
    fn layers_scale_with_the_card() {
        let mut box_ = layer(0., 0., true, 0.);
        box_.x = 45.;
        box_.y = -90.;
        assert_eq!(
            effect_layer_rect(&box_, 225.),
            [22.5, -45., 225., EFFECT_REF_HEIGHT as f32 / 2.]
        );
    }

    #[test]
    fn particles_are_stable() {
        let sparkles = preset_particles(EffectPreset::Sparkles);
        assert_eq!(sparkles.len(), 16);
        assert_eq!(sparkles, preset_particles(EffectPreset::Sparkles));
        for (i, p) in sparkles.iter().enumerate() {
            if i % 2 == 0 {
                assert!(p.x <= 24.);
            } else {
                assert!(p.x >= 76.);
            }
            assert!((9. ..=18.).contains(&p.size));
            assert!(p.delay <= 0. && p.delay >= -p.duration);
        }
        assert_eq!(preset_particles(EffectPreset::Aurora).len(), 3);
        assert_ne!(
            preset_particles(EffectPreset::Snow)[0],
            preset_particles(EffectPreset::Embers)[0]
        );
    }

    #[test]
    fn reads_from_the_profile() {
        let profile = DiddyProfile::from_json(&json!({
            "v": 1,
            "nameplate": { "preset": "mint" },
            "effect": { "preset": "hearts" },
            "frame": { "preset": "neon" },
        }))
        .unwrap();
        assert!(nameplate(Some(&profile)).is_some());
        assert_eq!(
            profile_effect(Some(&profile)),
            Some(ProfileEffect::Preset(EffectPreset::Hearts))
        );
        assert_eq!(
            profile_frame(Some(&profile)),
            Some(ProfileFrame::Preset(FramePreset::Neon))
        );
        assert_eq!(nameplate(None), None);
    }
}
