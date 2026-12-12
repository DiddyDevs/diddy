//! Editing the user's own emoji and sticker pack (#80): the account data
//! `im.ponies.user_emotes` (MSC2545), which [`crate::stickers`] reads.
//!
//! Changes are read-change-write on the server's copy, never on the local
//! store, which may lag behind a change made on another device. Everything
//! but the pack's `images` (its name, icon, usage, unknown fields) is kept as
//! it is. Pictures are uploaded with their size, type and dimensions in
//! `info`, so stickers sent from the pack need no measuring.
//!
//! The rules (shortcodes, the JSON changes) are pure functions with tests.

use anyhow::{Context as _, Result, bail};
use matrix_sdk::Client;
use matrix_sdk::ruma::events::AnyGlobalAccountDataEventContent;
use matrix_sdk::ruma::serde::Raw;
use serde_json::{Map, Value, json};
use tokio::sync::Mutex;

use crate::profile::ImageUpload;
use crate::service::{Core, CoreFuture};
use crate::stickers::{PackUsage, StickerInfo, USER_EMOTES, complete_info};

/// One read-change-write of the pack at a time.
static WRITES: Mutex<()> = Mutex::const_new(());

/// Shortcode used when a file name has no usable character.
const FALLBACK_SHORTCODE: &str = "emoji";
/// Longest shortcode the editor suggests, in characters.
const MAX_SUGGESTED_LEN: usize = 32;

/// One picture of the user's pack, as the editor lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackImage {
    pub shortcode: String,
    pub mxc_uri: String,
    pub usage: PackUsage,
}

/// Why a shortcode cannot be used; `None` if it can. The text is shown.
///
/// Shortcodes are typed between colons (`:cat:`), so they need at least one
/// character and no colon or white space.
pub fn shortcode_problem(shortcode: &str) -> Option<&'static str> {
    if shortcode.is_empty() {
        Some("The shortcode is empty.")
    } else if shortcode.contains(':') {
        Some("A shortcode cannot contain a colon.")
    } else if shortcode.chars().any(char::is_whitespace) {
        Some("A shortcode cannot contain spaces.")
    } else {
        None
    }
}

/// A shortcode for a picture from its file name: the name without its
/// extension, with every run of characters other than letters, digits, `-`
/// and `_` turned into one `_`. If `taken` has it already, `_2`, `_3`, ...
/// is added, compared without case, as the board sorts.
pub fn suggest_shortcode(file_name: &str, taken: &[&str]) -> String {
    let stem = match file_name.rsplit_once('.') {
        Some((stem, _)) if !stem.is_empty() => stem,
        _ => file_name,
    };
    let mut base = String::new();
    for c in stem.chars() {
        if c.is_alphanumeric() || c == '-' || c == '_' {
            base.push(c);
        } else if !base.ends_with('_') {
            base.push('_');
        }
    }
    let base: String = base
        .trim_matches('_')
        .chars()
        .take(MAX_SUGGESTED_LEN)
        .collect();
    let base = if base.is_empty() {
        FALLBACK_SHORTCODE.to_owned()
    } else {
        base
    };
    let is_taken = |code: &str| {
        taken
            .iter()
            .any(|t| t.to_lowercase() == code.to_lowercase())
    };
    if !is_taken(&base) {
        return base;
    }
    (2..)
        .map(|n| format!("{base}_{n}"))
        .find(|code| !is_taken(code))
        .expect("an unused number exists")
}

/// The pictures of a pack's content, sorted by shortcode as the board shows
/// them. Images without a string `url` are left out.
pub fn pack_images(content: &Value) -> Vec<PackImage> {
    let Some(images) = content.get("images").and_then(Value::as_object) else {
        return Vec::new();
    };
    let default_usage = PackUsage::parse(content["pack"].get("usage")).unwrap_or_default();
    let mut list: Vec<PackImage> = images
        .iter()
        .filter_map(|(shortcode, image)| {
            Some(PackImage {
                shortcode: shortcode.clone(),
                mxc_uri: image.get("url")?.as_str()?.to_owned(),
                usage: PackUsage::parse(image.get("usage")).unwrap_or(default_usage),
            })
        })
        .collect();
    list.sort_by(|a, b| {
        a.shortcode
            .to_lowercase()
            .cmp(&b.shortcode.to_lowercase())
            .then_with(|| a.shortcode.cmp(&b.shortcode))
    });
    list
}

/// The pack's content as an object, with `images` as an object.
fn editable(content: &Value) -> Map<String, Value> {
    let mut object = content.as_object().cloned().unwrap_or_default();
    if !object.get("images").is_some_and(Value::is_object) {
        object.insert("images".into(), Value::Object(Map::new()));
    }
    object
}

fn info_json(info: &StickerInfo) -> Value {
    let mut out = Map::new();
    if let Some(w) = info.width {
        out.insert("w".into(), json!(w));
    }
    if let Some(h) = info.height {
        out.insert("h".into(), json!(h));
    }
    if let Some(mimetype) = &info.mimetype {
        out.insert("mimetype".into(), json!(mimetype));
    }
    if let Some(size) = info.size {
        out.insert("size".into(), json!(size));
    }
    Value::Object(out)
}

/// The content with a new picture. `Err` (a message for the user) if the
/// shortcode is unusable or taken; replacing is done by removing first.
pub fn with_image(
    content: &Value,
    shortcode: &str,
    mxc_uri: &str,
    info: &StickerInfo,
) -> Result<Value, String> {
    if let Some(problem) = shortcode_problem(shortcode) {
        return Err(problem.to_owned());
    }
    let mut object = editable(content);
    let images = object
        .get_mut("images")
        .and_then(Value::as_object_mut)
        .expect("editable makes images an object");
    if images.contains_key(shortcode) {
        return Err(format!("There is already an emoji called :{shortcode}:."));
    }
    images.insert(
        shortcode.to_owned(),
        json!({ "url": mxc_uri, "info": info_json(info) }),
    );
    Ok(Value::Object(object))
}

/// The content without the picture, or `None` if the pack does not have it
/// (then nothing needs to be written).
pub fn without_image(content: &Value, shortcode: &str) -> Option<Value> {
    let mut object = editable(content);
    object
        .get_mut("images")
        .and_then(Value::as_object_mut)?
        .remove(shortcode)?;
    Some(Value::Object(object))
}

/// The pack on the server; `Null` when there is none. A network error stays
/// an error: never overwrite the pack after one.
async fn fetch(client: &Client) -> Result<Value> {
    let raw = client
        .account()
        .fetch_account_data(USER_EMOTES.into())
        .await?;
    Ok(match raw {
        Some(raw) => raw.deserialize_as_unchecked().unwrap_or(Value::Null),
        None => Value::Null,
    })
}

async fn write(client: &Client, content: &Value) -> Result<()> {
    let raw: Raw<AnyGlobalAccountDataEventContent> = Raw::new(content)?.cast_unchecked();
    client
        .account()
        .set_account_data_raw(USER_EMOTES.into(), raw)
        .await
        .context("Could not save the emoji pack")?;
    Ok(())
}

pub(crate) async fn upload_image(
    client: &Client,
    path: std::path::PathBuf,
) -> Result<(String, StickerInfo)> {
    let image = tokio::task::spawn_blocking(move || ImageUpload::read(&path))
        .await
        .context("reading the picture was interrupted")?
        .map_err(anyhow::Error::msg)?;
    let info = complete_info(&StickerInfo::default(), &image.data);
    let mime: mime::Mime = image.mime.parse().context("invalid image type")?;
    let uri = client
        .media()
        .upload(&mime, image.data, None)
        .await
        .context("Could not upload the picture.")?
        .content_uri;
    Ok((uri.to_string(), info))
}

impl Core {
    /// The pictures of the user's own pack as the server has them now (#80).
    pub fn user_pack_images(&self) -> CoreFuture<Vec<PackImage>> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            Ok(pack_images(&fetch(&client).await?))
        })
    }

    /// Adds the picture at `path` to the user's own emoji pack (#80).
    pub fn add_user_pack_image(
        &self,
        shortcode: String,
        path: std::path::PathBuf,
        usage: PackUsage,
    ) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            if let Some(problem) = shortcode_problem(&shortcode) {
                bail!("{problem}");
            }
            let client = core.client().await?;
            // Checked before the upload, so a taken shortcode uploads nothing.
            if fetch(&client).await?["images"].get(&shortcode).is_some() {
                bail!("There is already an emoji called :{shortcode}:.");
            }
            let (uri, info) = upload_image(&client, path).await?;
            let _guard = WRITES.lock().await;
            let current = fetch(&client).await?;
            let mut next =
                with_image(&current, &shortcode, &uri, &info).map_err(anyhow::Error::msg)?;
            next["images"][&shortcode]["usage"] = usage.json();
            write(&client, &next).await
        })
    }

    /// Removes a picture from the user's own emoji pack (#80). Removing one
    /// that is gone already is not an error.
    pub fn remove_user_pack_image(&self, shortcode: String) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let _guard = WRITES.lock().await;
            let current = fetch(&client).await?;
            match without_image(&current, &shortcode) {
                Some(next) => write(&client, &next).await,
                None => Ok(()),
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortcodes_need_text_without_colons_or_spaces() {
        assert_eq!(shortcode_problem("cat"), None);
        assert_eq!(shortcode_problem("Cat-2_x"), None);
        assert!(shortcode_problem("").is_some());
        assert!(shortcode_problem("a:b").is_some());
        assert!(shortcode_problem("a b").is_some());
        assert!(shortcode_problem("a\tb").is_some());
    }

    #[test]
    fn suggestions_come_from_the_file_name() {
        assert_eq!(suggest_shortcode("party parrot.gif", &[]), "party_parrot");
        assert_eq!(suggest_shortcode("cat.final.png", &[]), "cat_final");
        assert_eq!(suggest_shortcode("  a -- b!!.webp", &[]), "a_--_b");
        assert_eq!(suggest_shortcode("Größe.png", &[]), "Größe");
        assert_eq!(suggest_shortcode(".png", &[]), "png");
        assert_eq!(suggest_shortcode("!!!.png", &[]), "emoji");
        assert_eq!(suggest_shortcode("noext", &[]), "noext");
        let long = format!("{}.png", "x".repeat(50));
        assert_eq!(suggest_shortcode(&long, &[]).len(), 32);
    }

    #[test]
    fn suggestions_skip_taken_shortcodes_ignoring_case() {
        assert_eq!(suggest_shortcode("cat.png", &["Cat"]), "cat_2");
        assert_eq!(suggest_shortcode("cat.png", &["cat", "cat_2"]), "cat_3");
        assert_eq!(suggest_shortcode("dog.png", &["cat"]), "dog");
    }

    #[test]
    fn images_are_listed_sorted_and_need_a_url() {
        let content = json!({
            "images": {
                "zebra": { "url": "mxc://s/z" },
                "Apple": { "url": "mxc://s/a" },
                "nourl": { "body": "x" },
            }
        });
        assert_eq!(
            pack_images(&content),
            [
                PackImage {
                    shortcode: "Apple".into(),
                    mxc_uri: "mxc://s/a".into(),
                    usage: PackUsage::Both
                },
                PackImage {
                    shortcode: "zebra".into(),
                    mxc_uri: "mxc://s/z".into(),
                    usage: PackUsage::Both
                },
            ]
        );
        assert!(pack_images(&Value::Null).is_empty());
        assert!(pack_images(&json!({ "images": [] })).is_empty());
    }

    #[test]
    fn adding_keeps_the_rest_of_the_pack() {
        let content = json!({
            "pack": { "display_name": "Mine", "usage": ["emoticon"] },
            "images": { "old": { "url": "mxc://s/old" } },
            "unknown": 1,
        });
        let info = StickerInfo {
            width: Some(64),
            height: Some(32),
            mimetype: Some("image/png".into()),
            size: Some(900),
        };
        let next = with_image(&content, "new", "mxc://s/new", &info).unwrap();
        assert_eq!(
            next,
            json!({
                "pack": { "display_name": "Mine", "usage": ["emoticon"] },
                "images": {
                    "old": { "url": "mxc://s/old" },
                    "new": {
                        "url": "mxc://s/new",
                        "info": { "w": 64, "h": 32, "mimetype": "image/png", "size": 900 }
                    },
                },
                "unknown": 1,
            })
        );
        // The sticker board reads the picture back with its info.
        let sources = crate::stickers::PackSources {
            user_pack: Some(next),
            ..Default::default()
        };
        let packs = crate::stickers::merge_packs(&sources);
        let added = packs[0].emoticons.iter().find(|i| i.shortcode == "new");
        assert_eq!(added.map(|i| i.info.clone()), Some(info));
    }

    #[test]
    fn adding_to_no_or_a_broken_pack_starts_one() {
        let info = StickerInfo::default();
        for content in [Value::Null, json!([]), json!({ "images": "broken" })] {
            let next = with_image(&content, "a", "mxc://s/a", &info).unwrap();
            assert_eq!(
                next["images"],
                json!({ "a": { "url": "mxc://s/a", "info": {} } })
            );
        }
    }

    #[test]
    fn adding_refuses_taken_and_bad_shortcodes() {
        let content = json!({ "images": { "cat": { "url": "mxc://s/c" } } });
        let info = StickerInfo::default();
        assert!(with_image(&content, "cat", "mxc://s/x", &info).is_err());
        assert!(with_image(&content, "a b", "mxc://s/x", &info).is_err());
        assert!(with_image(&content, "", "mxc://s/x", &info).is_err());
    }

    #[test]
    fn removing_drops_only_that_picture() {
        let content = json!({
            "pack": { "display_name": "Mine" },
            "images": {
                "a": { "url": "mxc://s/a" },
                "b": { "url": "mxc://s/b" },
            }
        });
        assert_eq!(
            without_image(&content, "a"),
            Some(json!({
                "pack": { "display_name": "Mine" },
                "images": { "b": { "url": "mxc://s/b" } }
            }))
        );
        assert_eq!(without_image(&content, "missing"), None);
        assert_eq!(without_image(&Value::Null, "a"), None);
    }
}
