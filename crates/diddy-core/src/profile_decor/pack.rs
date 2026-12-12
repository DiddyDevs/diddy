//! Editable profile decorations. ZIP members stay in memory and configuration
//! URLs are only identifiers. Only validated image bytes go to the server.

use std::io::{Cursor, Read};
use std::path::PathBuf;

use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};

use super::{
    EffectPreset, FramePreset, MAX_EFFECT_LAYERS, MAX_FRAME_LAYERS, NAMEPLATE_PRESETS,
    ProfileEffect, ProfileFrame, parse_effect, parse_frame, parse_nameplate,
};
use crate::profile::{DiddyProfile, ImageUpload, MAX_IMAGE_BYTES, safe_color};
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
            Self::Nameplate => NAMEPLATE_PRESETS.iter().map(|p| (p.id, p.label)).collect(),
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

/// Keep unedited decoration payloads intact, including older clients' metadata.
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
        self.0[slot as usize] = preset
            .filter(|id| slot.presets().iter().any(|(key, _)| id == key))
            .map(|id| json!({"preset": id}));
    }

    pub fn selected(&self, slot: Slot) -> Option<&str> {
        let value = self.0[slot as usize].as_ref()?;
        value
            .get("preset")
            .and_then(Value::as_str)
            .or(Some("custom"))
    }

    pub fn set_uploaded(&mut self, slot: Slot, value: Value) {
        self.0[slot as usize] = Some(value);
    }
}

const PACK_MAX: usize = 24 * 1024 * 1024;
const CONFIG_MAX: usize = 128 * 1024;

fn limited(reader: impl Read, max: usize) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    reader.take(max as u64 + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= max, "The decoration exceeds the size limit.");
    Ok(bytes)
}

struct Pack {
    images: Vec<ImageUpload>,
    config: Value,
    layers: Vec<Value>,
}

fn base(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// Match filenames or collection roles before falling back to layer order.
/// Never resolve a reference outside the selected archive.
fn layer_plan(
    slot: Slot,
    images: &[String],
    config: &Value,
    meta: &Value,
) -> Result<Vec<(usize, Value)>> {
    ensure!(!images.is_empty(), "This ZIP contains no usable images.");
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
        ensure!(layers.len() <= max, "Only {max} layers are supported.");
        let mut plan = Vec::new();
        for (index, layer) in layers.iter().enumerate() {
            ensure!(layer.is_object(), "Invalid layer configuration.");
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
                .context("A layer image is missing.")?;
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
            return Ok(Self {
                images: vec![ImageUpload::from_bytes(bytes).map_err(anyhow::Error::msg)?],
                config: json!({}),
                layers: vec![json!({})],
            });
        }
        let mut archive = zip::ZipArchive::new(Cursor::new(bytes))?;
        ensure!(archive.len() <= 256, "Too many entries in the ZIP.");
        let mut images = Vec::new();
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
                _ if [".png", ".jpg", ".jpeg", ".webp", ".gif"]
                    .iter()
                    .any(|ext| lower.ends_with(ext)) =>
                {
                    images.push(name)
                }
                _ => {}
            }
        }
        images.sort_by_key(|name| {
            let path = name.to_ascii_lowercase();
            (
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
        let plan = layer_plan(slot, &images, &config, &meta)?;
        let mut pack = Self {
            images: Vec::new(),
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

    /// The parser clamps geometry and timings and drops unrelated pack data.
    fn payload(mut self, slot: Slot, uris: Vec<String>) -> Result<Value> {
        ensure!(self.layers.len() == uris.len(), "Missing decoration layer.");
        if slot == Slot::Nameplate {
            let mut value = json!({"imageMxc": uris.first()});
            if let Some(color) = self.config["color"].as_str().and_then(safe_color) {
                value["color"] = json!(color);
            }
            ensure!(parse_nameplate(&value).is_some(), "Invalid nameplate.");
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
                anyhow::bail!("Invalid frame.")
            };
            let mut value = json!(geometry);
            value["layers"] = json!(layers);
            Ok(value)
        } else {
            let Some(ProfileEffect::Layers { layers, .. }) = parse_effect(&raw) else {
                anyhow::bail!("Invalid effect.")
            };
            Ok(json!({"layers": layers}))
        }
    }
}

impl Core {
    pub fn upload_decoration(&self, slot: Slot, path: PathBuf) -> CoreFuture<Value> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let mut pack = tokio::task::spawn_blocking(move || {
                let bytes = limited(std::fs::File::open(path)?, PACK_MAX)?;
                Pack::read(slot, bytes)
            })
            .await??;
            let mut uris = Vec::new();
            for picture in std::mem::take(&mut pack.images) {
                let uploaded = client
                    .media()
                    .upload(&picture.mime.parse()?, picture.data, None)
                    .await?;
                uris.push(uploaded.content_uri.to_string());
            }
            pack.payload(slot, uris)
        })
    }
}
