//! Editable profile decorations. ZIP members stay in memory and configuration
//! URLs are only identifiers. Only validated image and video bytes go to the
//! server.

use std::io::{Cursor, Read};
use std::path::PathBuf;

use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};

use super::video::{VideoUpload, WEBM, sniff_video_mime};
use super::{
    EffectPreset, FramePreset, MAX_EFFECT_LAYERS, MAX_FRAME_LAYERS, NAMEPLATE_PRESETS, Nameplate,
    NameplateFit, ProfileEffect, ProfileFrame, parse_effect, parse_frame, parse_nameplate,
};
use crate::profile::{
    DiddyProfile, ImagePos, ImageUpload, MAX_IMAGE_BYTES, safe_color, sniff_image_mime,
};
use crate::{Core, CoreFuture};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Slot {
    Nameplate,
    Effect,
    Frame,
}

impl Slot {
    pub const ALL: [Slot; 3] = [Slot::Nameplate, Slot::Effect, Slot::Frame];

    pub fn key(self) -> &'static str {
        match self {
            Self::Nameplate => "nameplate",
            Self::Effect => "effect",
            Self::Frame => "frame",
        }
    }

    pub fn presets(self) -> Vec<(&'static str, &'static str)> {
        use EffectPreset::*;
        use FramePreset::*;
        match self {
            Self::Nameplate => NAMEPLATE_PRESETS
                .iter()
                .map(|p| (p.id, diddy_i18n::text(p.label)))
                .collect(),
            Self::Effect => [Sparkles, Petals, Embers, Snow, Hearts, Aurora]
                .into_iter()
                .map(|p| (p.id(), p.label()))
                .collect(),
            Self::Frame => [
                ("glow", Glow),
                ("gold", Gold),
                ("vines", Vines),
                ("neon", Neon),
                ("pixel", Pixel),
            ]
            .into_iter()
            .map(|(id, p)| (id, p.label()))
            .collect(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Decorations([Option<Value>; 3]);

impl Decorations {
    pub fn from_profile(profile: Option<&DiddyProfile>) -> Self {
        Self(Slot::ALL.map(|slot| profile?.extra.get(slot.key()).cloned()))
    }

    pub fn apply(&self, profile: &mut DiddyProfile) {
        for slot in Slot::ALL {
            if let Some(value) = &self.0[slot as usize] {
                profile.extra.insert(slot.key().to_owned(), value.clone());
            } else {
                profile.extra.remove(slot.key());
            }
        }
    }

    pub fn select(&mut self, slot: Slot, preset: Option<&str>) {
        let preset = preset.filter(|id| slot.presets().iter().any(|(key, _)| id == key));
        if slot == Slot::Nameplate {
            return self.edit_nameplate(NameplateEdit::Preset(preset.map(str::to_owned)));
        }
        self.0[slot as usize] = preset.map(|id| json!({"preset": id}));
    }

    /// Takes the whole decoration away.
    pub fn clear(&mut self, slot: Slot) {
        self.0[slot as usize] = None;
    }

    pub fn selected(&self, slot: Slot) -> Option<&str> {
        let value = self.0[slot as usize].as_ref()?;
        // A nameplate with only a style set draws nothing.
        if slot == Slot::Nameplate {
            parse_nameplate(value)?;
        }
        value
            .get("preset")
            .and_then(Value::as_str)
            .or(Some("custom"))
    }

    /// An import: a nameplate's picture or video (and the colour of its
    /// pack) goes into the nameplate in place of the previous one, keeping
    /// the rest; an effect or frame is replaced. A video without a still
    /// picture of its own keeps the picture that was there as its still.
    pub fn set_uploaded(&mut self, slot: Slot, value: Value) {
        if slot != Slot::Nameplate {
            self.0[slot as usize] = Some(value);
            return;
        }
        let needs_still = value.get("videoMxc").is_some() && value.get("imageMxc").is_none();
        let own_picture = self
            .nameplate()
            .is_some_and(|plate| plate.image_mxc.is_some() && plate.video_mxc.is_none());
        if !(needs_still && own_picture) {
            self.edit_nameplate(NameplateEdit::RemoveMedia);
        }
        let mut plate = self.raw_nameplate();
        if let Value::Object(upload) = value {
            plate.extend(upload);
        }
        self.store_nameplate(plate);
    }

    /// The nameplate as edited, for the controls of its card.
    pub fn nameplate(&self) -> Option<Nameplate> {
        parse_nameplate(self.0[Slot::Nameplate as usize].as_ref()?)
    }

    /// The style of the nameplate as edited, even while it draws nothing.
    pub fn nameplate_fit(&self) -> NameplateFit {
        let full = self.0[Slot::Nameplate as usize]
            .as_ref()
            .and_then(|value| value.get("fit"))
            .and_then(Value::as_str)
            == Some("full");
        if full {
            NameplateFit::Full
        } else {
            NameplateFit::Fade
        }
    }

    /// One change from the nameplate card (#599), written in the previous
    /// client's format so both clients show each other's nameplates: keys
    /// that are off are left out (`fit` only as `"full"`, `flow` only as
    /// `true`). Keys this client does not know stay as they are.
    pub fn edit_nameplate(&mut self, edit: NameplateEdit) {
        let mut plate = self.raw_nameplate();
        let mut set = |key: &str, value: Option<Value>| match value {
            Some(value) => {
                plate.insert(key.to_owned(), value);
            }
            None => {
                plate.remove(key);
            }
        };
        match edit {
            NameplateEdit::Fit(fit) => {
                set("fit", (fit == NameplateFit::Full).then(|| json!("full")));
            }
            NameplateEdit::Preset(preset) => {
                let preset =
                    preset.filter(|id| NAMEPLATE_PRESETS.iter().any(|p| p.id == id.as_str()));
                if preset.is_none() {
                    set("flow", None);
                }
                set("preset", preset.map(Value::from));
            }
            NameplateEdit::Flow(flow) => set("flow", flow.then_some(Value::Bool(true))),
            NameplateEdit::Color(color) => {
                set(
                    "color",
                    color.as_deref().and_then(safe_color).map(Value::from),
                );
            }
            NameplateEdit::ImagePos(pos) => set("imagePos", pos.map(image_pos_value)),
            NameplateEdit::RemoveMedia => {
                set("imageMxc", None);
                set("videoMxc", None);
                set("imagePos", None);
            }
        }
        self.store_nameplate(plate);
    }

    fn raw_nameplate(&self) -> serde_json::Map<String, Value> {
        self.0[Slot::Nameplate as usize]
            .as_ref()
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default()
    }

    fn store_nameplate(&mut self, plate: serde_json::Map<String, Value>) {
        self.0[Slot::Nameplate as usize] = (!plate.is_empty()).then_some(Value::Object(plate));
    }
}

/// A change to the nameplate from Settings → Profile → Avatar (#599).
#[derive(Clone, Debug, PartialEq)]
pub enum NameplateEdit {
    /// "Fade in" or "Whole row".
    Fit(NameplateFit),
    /// A gradient preset by id, or none (which also stops it flowing).
    Preset(Option<String>),
    /// The preset gradient moves.
    Flow(bool),
    /// The colour wash; `None` clears it. Not a colour: cleared too.
    Color(Option<String>),
    /// The visible part of the picture; `None` is the middle.
    ImagePos(Option<ImagePos>),
    /// Takes away the picture or video and its position.
    RemoveMedia,
}

fn image_pos_value(pos: ImagePos) -> Value {
    let round = |value: f64| (value * 100.).round() / 100.;
    json!({
        "x": round(pos.x.clamp(0., 100.)),
        "y": round(pos.y.clamp(0., 100.)),
        "zoom": round(pos.zoom.clamp(1., 3.)),
    })
}

const PACK_MAX: usize = 24 * 1024 * 1024;
const CONFIG_MAX: usize = 128 * 1024;

fn limited(reader: impl Read, max: usize) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    reader.take(max as u64 + 1).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() <= max,
        diddy_i18n::t!("The decoration exceeds the size limit.")
    );
    Ok(bytes)
}

/// An import that was checked and uploaded, for the editor's form.
#[derive(Clone, Debug, PartialEq)]
pub struct ImportedDecoration {
    /// For [`Decorations::set_uploaded`].
    pub value: Value,
    /// It is a WebM video, which Diddy cannot play itself.
    pub webm: bool,
}

struct Pack {
    images: Vec<ImageUpload>,
    /// A nameplate's video; `images` then holds its still picture, if any.
    video: Option<VideoUpload>,
    config: Value,
    layers: Vec<Value>,
}

fn base(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

fn has_extension(name: &str, extensions: &[&str]) -> bool {
    let name = name.to_ascii_lowercase();
    extensions.iter().any(|ext| {
        name.strip_suffix(ext)
            .is_some_and(|stem| stem.ends_with('.'))
    })
}

/// Which file of a nameplate pack comes first, as in the previous client: a
/// moving picture, which unlike a video can be transparent, then a video,
/// then a still. MP4 goes before WebM because Diddy plays it.
fn nameplate_rank(name: &str) -> u8 {
    if has_extension(name, &["apng", "gif", "webp"]) {
        0
    } else if has_extension(name, &["mp4"]) {
        1
    } else if has_extension(name, &["webm"]) {
        2
    } else {
        3
    }
}

/// Match filenames or collection roles before falling back to layer order.
/// Never resolve a reference outside the selected archive.
fn layer_plan(
    slot: Slot,
    images: &[String],
    config: &Value,
    meta: &Value,
) -> Result<Vec<(usize, Value)>> {
    ensure!(
        !images.is_empty(),
        diddy_i18n::t!("This ZIP contains no usable images.")
    );
    if slot == Slot::Nameplate {
        return Ok(vec![(0, json!({}))]);
    }
    let (key, max) = if slot == Slot::Effect {
        ("effects", MAX_EFFECT_LAYERS)
    } else {
        ("layers", MAX_FRAME_LAYERS)
    };
    if let Some(layers) = config
        .get(key)
        .or_else(|| config.get("layers"))
        .and_then(Value::as_array)
        .filter(|v| !v.is_empty())
    {
        ensure!(
            layers.len() <= max,
            diddy_i18n::t!("Only {{max}} layers are supported.", max = max)
        );
        let mut plan = Vec::new();
        for (index, layer) in layers.iter().enumerate() {
            ensure!(
                layer.is_object(),
                diddy_i18n::t!("Invalid layer configuration.")
            );
            let role = if slot == Slot::Frame {
                format!("layers[{index}]")
            } else {
                format!("effects[{index}].src")
            };
            let asset = meta["assets"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|asset| {
                    asset["roles"]
                        .as_array()
                        .is_some_and(|roles| roles.iter().any(|r| r == &role))
                        || (layer["src"].is_string() && layer["src"] == asset["url"])
                });
            let file = asset
                .and_then(|a| a["file"].as_str())
                .or_else(|| layer["file"].as_str())
                .or_else(|| layer["src"].as_str());
            let named =
                file.and_then(|file| images.iter().position(|name| base(name) == base(file)));
            let by_id = layer["id"]
                .as_str()
                .and_then(|id| images.iter().position(|name| base(name).contains(id)));
            let i = named
                .or(by_id)
                .or_else(|| (0..images.len()).find(|n| !plan.iter().any(|(i, _)| i == n)))
                .context(diddy_i18n::t!("A layer image is missing."))?;
            let mut spec = layer.clone();
            if slot == Slot::Frame && !spec["anchor"].is_string() {
                spec["anchor"] = json!("top");
            }
            plan.push((i, spec));
        }
        return Ok(plan);
    }
    if slot == Slot::Frame {
        let find = |a: &str, b: &str| {
            images.iter().position(|path| {
                let name = base(path).to_ascii_lowercase();
                name.contains(a) || name.contains(b)
            })
        };
        if let (Some(top), Some(bottom)) = (find("top", "oben"), find("bottom", "unten"))
            && top != bottom
        {
            return Ok(vec![
                (top, json!({"anchor":"top"})),
                (bottom, json!({"anchor":"bottom"})),
            ]);
        }
    }
    Ok(vec![(0, json!({}))])
}

impl Pack {
    fn read(slot: Slot, bytes: Vec<u8>) -> Result<Self> {
        if !bytes.starts_with(b"PK") {
            if slot == Slot::Nameplate {
                if let Some(mime) = sniff_video_mime(&bytes) {
                    return Ok(Self::with_video(
                        VideoUpload::from_bytes(mime, bytes)?,
                        None,
                        json!({}),
                    ));
                }
                ensure!(
                    sniff_image_mime(&bytes).is_some(),
                    diddy_i18n::t!("Please choose a PNG, JPG, GIF, WebP, WebM or MP4 file.")
                );
            }
            return Ok(Self {
                images: vec![ImageUpload::from_bytes(bytes).map_err(anyhow::Error::msg)?],
                video: None,
                config: json!({}),
                layers: vec![json!({})],
            });
        }
        let mut archive = zip::ZipArchive::new(Cursor::new(bytes))?;
        ensure!(
            archive.len() <= 256,
            diddy_i18n::t!("Too many entries in the ZIP.")
        );
        let mut images = Vec::new();
        let mut videos = Vec::new();
        let mut config = Value::Null;
        let mut meta = Value::Null;
        for i in 0..archive.len() {
            let entry = archive.by_index(i)?;
            if entry.enclosed_name().is_none() || entry.is_dir() {
                continue;
            }
            let name = entry.name()?.into_owned();
            let lower = base(&name).to_ascii_lowercase();
            if lower.starts_with('.') || lower.contains("preview") || lower.contains("vorschau") {
                continue;
            }
            match lower.as_str() {
                "konfiguration.json" | "configuration.json" | "config.json" if config.is_null() => {
                    config = serde_json::from_slice(&limited(entry, CONFIG_MAX)?)?;
                }
                "metadaten.json" | "metadata.json" if meta.is_null() => {
                    meta = serde_json::from_slice(&limited(entry, CONFIG_MAX)?)?;
                }
                _ if has_extension(&lower, &["png", "apng", "jpg", "jpeg", "webp", "gif"]) => {
                    images.push(name)
                }
                _ if slot == Slot::Nameplate && has_extension(&lower, &["mp4", "webm"]) => {
                    videos.push(name)
                }
                _ => {}
            }
        }
        images.sort_by_key(|name| {
            let path = name.to_ascii_lowercase();
            (
                (slot == Slot::Nameplate).then(|| nameplate_rank(name)),
                !["ebenen/", "phasen/", "layers/"]
                    .iter()
                    .any(|d| path.contains(d)),
                path,
            )
        });
        if config.is_null() {
            config = meta.clone();
        }
        if let Some(inner) = config
            .get("configuration")
            .or_else(|| config.get("frame_data"))
        {
            config = inner.clone();
        }
        videos.sort_by_key(|name| (nameplate_rank(name), name.to_ascii_lowercase()));
        if let Some(name) = videos.first()
            && images
                .first()
                .is_none_or(|image| nameplate_rank(name) < nameplate_rank(image))
        {
            let bytes = limited(archive.by_name(name)?, MAX_IMAGE_BYTES)?;
            let mime = sniff_video_mime(&bytes)
                .context(diddy_i18n::t!("This video cannot be played here."))?;
            let video = VideoUpload::from_bytes(mime, bytes)?;
            let still = match images.first().filter(|_| video.still.is_none()) {
                Some(name) => Some(
                    ImageUpload::from_bytes(limited(archive.by_name(name)?, MAX_IMAGE_BYTES)?)
                        .map_err(anyhow::Error::msg)?,
                ),
                None => None,
            };
            return Ok(Self::with_video(video, still, config));
        }
        let plan = layer_plan(slot, &images, &config, &meta)?;
        let mut pack = Self {
            images: Vec::new(),
            video: None,
            config,
            layers: Vec::new(),
        };
        let mut remaining = PACK_MAX;
        for (i, layer) in plan {
            let image = limited(archive.by_name(&images[i])?, remaining.min(MAX_IMAGE_BYTES))?;
            remaining -= image.len();
            pack.images
                .push(ImageUpload::from_bytes(image).map_err(anyhow::Error::msg)?);
            pack.layers.push(layer);
        }
        Ok(pack)
    }

    /// A nameplate that is a video, with its own first frame or else the
    /// `still` of the pack.
    fn with_video(mut video: VideoUpload, still: Option<ImageUpload>, config: Value) -> Self {
        let images: Vec<_> = video.still.take().or(still).into_iter().collect();
        Self {
            layers: vec![json!({}); images.len()],
            images,
            video: Some(video),
            config,
        }
    }

    /// The parser clamps geometry and timings and drops unrelated pack data.
    /// `uris` are those of the pictures, `video` that of the video.
    fn payload(mut self, slot: Slot, uris: Vec<String>, video: Option<String>) -> Result<Value> {
        ensure!(
            self.layers.len() == uris.len(),
            diddy_i18n::t!("Missing decoration layer.")
        );
        if slot == Slot::Nameplate {
            let mut value = json!({});
            if let Some(image) = uris.first() {
                value["imageMxc"] = json!(image);
            }
            if let Some(video) = video {
                value["videoMxc"] = json!(video);
            }
            if let Some(color) = self.config["color"].as_str().and_then(safe_color) {
                value["color"] = json!(color);
            }
            ensure!(
                parse_nameplate(&value).is_some(),
                diddy_i18n::t!("Invalid nameplate.")
            );
            return Ok(value);
        }
        for (layer, uri) in self.layers.iter_mut().zip(uris) {
            layer["mxc"] = json!(uri);
        }
        let mut raw = self.config.as_object().cloned().unwrap_or_default();
        raw.insert("layers".to_owned(), Value::Array(self.layers));
        let raw = Value::Object(raw);
        if slot == Slot::Frame {
            let Some(ProfileFrame::Layers { layers, geometry }) = parse_frame(&raw) else {
                anyhow::bail!(diddy_i18n::t!("Invalid frame."))
            };
            let mut value = json!(geometry);
            value["layers"] = json!(layers);
            Ok(value)
        } else {
            let Some(ProfileEffect::Layers { layers, .. }) = parse_effect(&raw) else {
                anyhow::bail!(diddy_i18n::t!("Invalid effect."))
            };
            Ok(json!({"layers": layers}))
        }
    }
}

impl Core {
    pub fn upload_decoration(&self, slot: Slot, path: PathBuf) -> CoreFuture<ImportedDecoration> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let mut pack = crate::tasks::task::spawn_blocking(move || {
                let bytes = limited(std::fs::File::open(path)?, PACK_MAX)?;
                Pack::read(slot, bytes)
            })
            .await
            .map_err(crate::tasks::error)??;
            let mut uris = Vec::new();
            for picture in std::mem::take(&mut pack.images) {
                let uploaded = client
                    .media()
                    .upload(&picture.mime.parse()?, picture.data, None)
                    .await
                    .map_err(crate::tasks::error)?;
                uris.push(uploaded.content_uri.to_string());
            }
            let mut video_uri = None;
            let mut webm = false;
            if let Some(video) = pack.video.take() {
                webm = video.mime == WEBM;
                let uploaded = client
                    .media()
                    .upload(&video.mime.parse()?, video.data, None)
                    .await
                    .map_err(crate::tasks::error)?;
                video_uri = Some(uploaded.content_uri.to_string());
            }
            Ok(ImportedDecoration {
                value: pack.payload(slot, uris, video_uri)?,
                webm,
            })
        })
    }
}

#[cfg(test)]
mod nameplate_edit_tests {
    use super::*;

    fn edited(edits: impl IntoIterator<Item = NameplateEdit>) -> Decorations {
        let mut decor = Decorations::default();
        for edit in edits {
            decor.edit_nameplate(edit);
        }
        decor
    }

    fn raw(decor: &Decorations) -> Option<&Value> {
        decor.0[Slot::Nameplate as usize].as_ref()
    }

    #[test]
    fn edits_are_written_in_the_previous_clients_format() {
        let decor = edited([
            NameplateEdit::Preset(Some("aurora".into())),
            NameplateEdit::Flow(true),
            NameplateEdit::Fit(NameplateFit::Full),
            NameplateEdit::Color(Some("#ABC".into())),
        ]);
        assert_eq!(
            raw(&decor),
            Some(&json!({ "preset": "aurora", "flow": true, "fit": "full", "color": "#aabbcc" }))
        );
        // Off is left out, not written as false or "fade".
        let mut decor = decor;
        decor.edit_nameplate(NameplateEdit::Flow(false));
        decor.edit_nameplate(NameplateEdit::Fit(NameplateFit::Fade));
        assert_eq!(
            raw(&decor),
            Some(&json!({ "preset": "aurora", "color": "#aabbcc" }))
        );
        let plate = decor.nameplate().unwrap();
        assert_eq!(plate.preset.unwrap().id, "aurora");
        assert_eq!(plate.color.as_deref(), Some("#aabbcc"));
    }

    #[test]
    fn no_preset_also_stops_the_flow_and_unknown_presets_are_none() {
        let mut decor = edited([
            NameplateEdit::Preset(Some("gold".into())),
            NameplateEdit::Flow(true),
            NameplateEdit::Color(Some("#112233".into())),
        ]);
        decor.select(Slot::Nameplate, None);
        assert_eq!(raw(&decor), Some(&json!({ "color": "#112233" })));
        decor.edit_nameplate(NameplateEdit::Preset(Some("rainbow".into())));
        assert_eq!(raw(&decor), Some(&json!({ "color": "#112233" })));
        // A colour that is no colour clears it, and an empty nameplate is none.
        decor.edit_nameplate(NameplateEdit::Color(Some("red; x".into())));
        assert_eq!(raw(&decor), None);
        assert_eq!(decor.selected(Slot::Nameplate), None);
    }

    #[test]
    fn a_preset_keeps_the_picture_and_style_like_the_previous_client() {
        let mut decor = Decorations::default();
        decor.set_uploaded(
            Slot::Nameplate,
            json!({ "imageMxc": "mxc://example.org/a", "color": "#ff0000" }),
        );
        decor.edit_nameplate(NameplateEdit::Fit(NameplateFit::Full));
        decor.select(Slot::Nameplate, Some("ocean"));
        assert_eq!(
            raw(&decor),
            Some(&json!({
                "imageMxc": "mxc://example.org/a", "color": "#ff0000",
                "fit": "full", "preset": "ocean"
            }))
        );
        assert_eq!(decor.selected(Slot::Nameplate), Some("ocean"));
        // Remove takes it all away.
        decor.clear(Slot::Nameplate);
        assert_eq!(raw(&decor), None);
    }

    #[test]
    fn a_new_picture_replaces_the_old_one_and_its_position() {
        let mut decor = edited([NameplateEdit::Preset(Some("mint".into()))]);
        decor.set_uploaded(
            Slot::Nameplate,
            json!({ "imageMxc": "mxc://example.org/a" }),
        );
        decor.edit_nameplate(NameplateEdit::ImagePos(Some(ImagePos {
            x: 120.,
            y: 33.333,
            zoom: 0.5,
        })));
        assert_eq!(
            raw(&decor).unwrap()["imagePos"],
            json!({ "x": 100.0, "y": 33.33, "zoom": 1.0 })
        );
        let mut old = raw(&decor).unwrap().clone();
        old["videoMxc"] = json!("mxc://example.org/v");
        decor.set_uploaded(Slot::Nameplate, old);
        decor.set_uploaded(
            Slot::Nameplate,
            json!({ "imageMxc": "mxc://example.org/b" }),
        );
        assert_eq!(
            raw(&decor),
            Some(&json!({ "preset": "mint", "imageMxc": "mxc://example.org/b" }))
        );
        decor.edit_nameplate(NameplateEdit::RemoveMedia);
        assert_eq!(raw(&decor), Some(&json!({ "preset": "mint" })));
    }

    #[test]
    fn a_style_alone_is_kept_but_draws_nothing() {
        let decor = edited([NameplateEdit::Fit(NameplateFit::Full)]);
        assert_eq!(raw(&decor), Some(&json!({ "fit": "full" })));
        assert_eq!(decor.nameplate_fit(), NameplateFit::Full);
        assert_eq!(decor.nameplate(), None);
        assert_eq!(decor.selected(Slot::Nameplate), None);
        // Keys of other clients survive an edit.
        let mut decor = Decorations::default();
        decor.set_uploaded(Slot::Frame, json!({ "preset": "gold" }));
        decor.0[Slot::Nameplate as usize] = Some(json!({ "preset": "gold", "x-other": 1 }));
        decor.edit_nameplate(NameplateEdit::Flow(true));
        assert_eq!(
            raw(&decor),
            Some(&json!({ "preset": "gold", "x-other": 1, "flow": true }))
        );
    }

    #[test]
    fn a_video_brings_its_still_or_keeps_the_picture_that_was_there() {
        let picture = json!({ "imageMxc": "mxc://example.org/a" });
        let webm = json!({ "videoMxc": "mxc://example.org/webm" });
        let mp4 =
            json!({ "imageMxc": "mxc://example.org/still", "videoMxc": "mxc://example.org/mp4" });

        let mut decor = edited([NameplateEdit::Preset(Some("mint".into()))]);
        decor.set_uploaded(Slot::Nameplate, webm.clone());
        assert_eq!(
            raw(&decor),
            Some(&json!({ "preset": "mint", "videoMxc": "mxc://example.org/webm" }))
        );
        // An own picture stays as the still of a video that has none.
        decor.set_uploaded(Slot::Nameplate, picture);
        decor.set_uploaded(Slot::Nameplate, webm.clone());
        assert_eq!(
            raw(&decor),
            Some(&json!({
                "preset": "mint",
                "imageMxc": "mxc://example.org/a",
                "videoMxc": "mxc://example.org/webm"
            }))
        );
        // A video with a still replaces both, and its still is not kept for
        // another video.
        decor.set_uploaded(Slot::Nameplate, mp4);
        assert_eq!(
            raw(&decor).unwrap()["imageMxc"],
            json!("mxc://example.org/still")
        );
        decor.set_uploaded(Slot::Nameplate, webm);
        assert_eq!(
            raw(&decor),
            Some(&json!({ "preset": "mint", "videoMxc": "mxc://example.org/webm" }))
        );
    }
}

#[cfg(test)]
mod nameplate_import_tests {
    use std::io::Write as _;

    use super::super::video::tests::{CLIP, webm};
    use super::*;

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\nstill";
    const GIF: &[u8] = b"GIF89a";

    fn zipped(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (name, data) in files {
            zip.start_file(*name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(data).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    /// The type of the video and the first picture of an import.
    fn read(bytes: Vec<u8>) -> (Option<&'static str>, Option<Vec<u8>>) {
        let pack = Pack::read(Slot::Nameplate, bytes).unwrap();
        assert_eq!(pack.images.len(), pack.layers.len());
        (
            pack.video.map(|video| video.mime),
            pack.images.into_iter().next().map(|image| image.data),
        )
    }

    #[test]
    fn a_video_file_is_a_nameplate_and_nothing_else() {
        let (video, still) = read(CLIP.to_vec());
        assert_eq!(video, Some("video/mp4"));
        assert!(still.unwrap().starts_with(b"\x89PNG"));
        assert_eq!(read(webm(Some(900.), &[])), (Some("video/webm"), None));
        assert_eq!(read(PNG.to_vec()), (None, Some(PNG.to_vec())));
        assert!(Pack::read(Slot::Frame, CLIP.to_vec()).is_err());
        assert_eq!(
            Pack::read(Slot::Nameplate, b"text".to_vec())
                .err()
                .unwrap()
                .to_string(),
            "Please choose a PNG, JPG, GIF, WebP, WebM or MP4 file."
        );
    }

    #[test]
    fn packs_prefer_moving_pictures_then_videos_then_stills() {
        let webm = webm(Some(900.), &[]);
        let all: &[(&str, &[u8])] = &[
            ("a.png", PNG),
            ("b.webm", &webm),
            ("c.mp4", CLIP),
            ("d.gif", GIF),
        ];
        assert_eq!(read(zipped(all)), (None, Some(GIF.to_vec())));
        // The MP4 has its own first frame, a WebM takes the pack's still.
        let (video, still) = read(zipped(&all[..3]));
        assert_eq!(video, Some("video/mp4"));
        assert_ne!(still.as_deref(), Some(PNG));
        assert_eq!(
            read(zipped(&all[..2])),
            (Some("video/webm"), Some(PNG.to_vec()))
        );
        assert_eq!(read(zipped(&all[..1])), (None, Some(PNG.to_vec())));
        // Other decorations have no videos.
        let effect = Pack::read(Slot::Effect, zipped(&all[..2])).unwrap();
        assert!(effect.video.is_none());
    }

    #[test]
    fn the_nameplate_of_a_video_is_written_like_the_previous_client() {
        let payload = |bytes: Vec<u8>, images: &[&str]| {
            Pack::read(Slot::Nameplate, bytes).unwrap().payload(
                Slot::Nameplate,
                images.iter().map(|uri| (*uri).to_owned()).collect(),
                Some("mxc://example.org/v".into()),
            )
        };
        assert_eq!(
            payload(CLIP.to_vec(), &["mxc://example.org/still"]).unwrap(),
            json!({ "imageMxc": "mxc://example.org/still", "videoMxc": "mxc://example.org/v" })
        );
        let pack = zipped(&[
            ("loop.webm", &webm(Some(900.), &[])),
            ("config.json", br##"{ "color": "#ABCDEF" }"##),
        ]);
        assert_eq!(
            payload(pack, &[]).unwrap(),
            json!({ "videoMxc": "mxc://example.org/v", "color": "#abcdef" })
        );
    }
}
