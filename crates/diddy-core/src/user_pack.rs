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

use std::path::PathBuf;

use anyhow::{Context as _, Result};
use futures_util::StreamExt as _;
use matrix_sdk::Client;
use serde_json::{Map, Value, json};

use crate::account_lists::fetch;
use crate::profile::ImageUpload;
use crate::service::{Core, CoreFuture};
use crate::stickers::{PackUsage, StickerInfo, USER_EMOTES, complete_info};

/// Shortcode used when a file name has no usable character.
const FALLBACK_SHORTCODE: &str = "emoji";
/// Longest shortcode the editor suggests, in characters.
const MAX_SUGGESTED_LEN: usize = 32;
/// Pictures uploaded at the same time.
const UPLOADS_AT_ONCE: usize = 4;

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
        Some(diddy_i18n::t!("The shortcode is empty."))
    } else if shortcode.contains(':') {
        Some(diddy_i18n::t!("A shortcode cannot contain a colon."))
    } else if shortcode.chars().any(char::is_whitespace) {
        Some(diddy_i18n::t!("A shortcode cannot contain spaces."))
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
        return Err(diddy_i18n::t!(
            "There is already an emoji called :{{shortcode}}:.",
            shortcode = shortcode
        ));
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

/// The content with the picture under another shortcode and for another use.
/// What else is known about it stays. `Err` is a message for the user.
pub(crate) fn with_edited(
    content: &Value,
    old: &str,
    shortcode: &str,
    usage: PackUsage,
) -> Result<Value, String> {
    if let Some(problem) = shortcode_problem(shortcode) {
        return Err(problem.to_owned());
    }
    let mut object = editable(content);
    let images = object
        .get_mut("images")
        .and_then(Value::as_object_mut)
        .expect("editable makes images an object");
    if old != shortcode && images.contains_key(shortcode) {
        return Err(diddy_i18n::t!(
            "There is already an emoji called :{{shortcode}}:.",
            shortcode = shortcode
        ));
    }
    let mut image = images
        .remove(old)
        .filter(Value::is_object)
        .ok_or_else(|| diddy_i18n::t!("The image no longer exists.").to_owned())?;
    image["usage"] = usage.json();
    images.insert(shortcode.to_owned(), image);
    Ok(Value::Object(object))
}

/// A picture that is on the server but in no pack yet.
#[derive(Clone, Debug)]
pub(crate) struct Uploaded {
    /// Of the file it comes from.
    pub name: String,
    pub uri: String,
    pub info: StickerInfo,
}

/// The content with new pictures, each under a shortcode from its file's name
/// that is still free. One that is in the pack already is not added again, so
/// the change can be repeated.
pub(crate) fn with_images(
    content: &Value,
    images: &[Uploaded],
    usage: PackUsage,
) -> Result<Value, String> {
    let mut next = content.clone();
    for image in images {
        let there = next["images"].as_object();
        let known = |entry: &Value| entry["url"].as_str() == Some(&image.uri);
        if there.is_some_and(|there| there.values().any(known)) {
            continue;
        }
        let taken: Vec<&str> = there
            .into_iter()
            .flat_map(Map::keys)
            .map(|k| &**k)
            .collect();
        let shortcode = suggest_shortcode(&image.name, &taken);
        next = with_image(&next, &shortcode, &image.uri, &image.info)?;
        next["images"][&shortcode]["usage"] = usage.json();
    }
    Ok(next)
}

/// Uploads the pictures, a few at a time; they keep their order. One that cannot
/// be uploaded does not stop the others: the second value says what was wrong,
/// for the user.
pub(crate) async fn upload_images(
    client: &Client,
    paths: &[PathBuf],
) -> (Vec<Uploaded>, Option<String>) {
    let mut uploads = futures_util::stream::iter(paths.to_vec())
        .map(|path| async move {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            let name = name.into_owned();
            (name, upload_image(client, path).await)
        })
        .buffered(UPLOADS_AT_ONCE);
    let mut uploaded = Vec::new();
    let mut failed = Vec::new();
    while let Some((name, result)) = uploads.next().await {
        match result {
            Ok((uri, info)) => uploaded.push(Uploaded { name, uri, info }),
            Err(err) => failed.push(format!("{name}: {err:#}")),
        }
    }
    (uploaded, (!failed.is_empty()).then(|| failed.join("\n")))
}

async fn upload_image(client: &Client, path: PathBuf) -> Result<(String, StickerInfo)> {
    let image = crate::tasks::task::spawn_blocking(move || ImageUpload::read(&path))
        .await
        .map_err(crate::tasks::error)
        .context("reading the picture was interrupted")?
        .map_err(anyhow::Error::msg)?;
    let info = complete_info(&StickerInfo::default(), &image.data);
    let mime: mime::Mime = image.mime.parse().context("invalid image type")?;
    let uri = client
        .media()
        .upload(&mime, image.data, None)
        .await
        .map_err(crate::tasks::error)
        .context(diddy_i18n::t!("Could not upload the picture."))?
        .content_uri;
    Ok((uri.to_string(), info))
}

impl Core {
    /// The pictures of the user's own pack as the server has them now (#80).
    pub fn user_pack_images(&self) -> CoreFuture<Vec<PackImage>> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            Ok(pack_images(&fetch(&client, USER_EMOTES).await?))
        })
    }

    /// Uploads the picture at `path` to be the icon of a role; answers its
    /// address.
    pub fn upload_role_icon(&self, path: PathBuf) -> CoreFuture<String> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            Ok(upload_image(&client, path).await?.0)
        })
    }

    /// Adds pictures to the user's own emoji pack (#80).
    pub fn add_user_pack_images(&self, paths: Vec<PathBuf>, usage: PackUsage) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let (images, failed) = upload_images(&client, &paths).await;
            if !images.is_empty() {
                let add = move |current: &Value| {
                    let next = with_images(current, &images, usage).map_err(anyhow::Error::msg)?;
                    Ok((next != *current).then_some(next))
                };
                core.change_account_list(&client, USER_EMOTES, add).await?;
            }
            failed.map_or(Ok(()), |failed| Err(anyhow::Error::msg(failed)))
        })
    }

    /// Gives a picture of the user's own pack another shortcode and use.
    pub fn edit_user_pack_image(
        &self,
        old: String,
        shortcode: String,
        usage: PackUsage,
    ) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let edit = move |current: &Value| {
                let next =
                    with_edited(current, &old, &shortcode, usage).map_err(anyhow::Error::msg)?;
                Ok((next != *current).then_some(next))
            };
            core.change_account_list(&client, USER_EMOTES, edit).await?;
            Ok(())
        })
    }

    /// Removes a picture from the user's own emoji pack (#80). Removing one
    /// that is gone already is not an error.
    pub fn remove_user_pack_image(&self, shortcode: String) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let remove = move |current: &Value| Ok(without_image(current, &shortcode));
            core.change_account_list(&client, USER_EMOTES, remove)
                .await?;
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// They get their shortcodes in this order, which is also the pack's.
    #[tokio::test]
    async fn uploads_keep_their_order_whichever_is_done_first() {
        use matrix_sdk::test_utils::mocks::MatrixMockServer;
        use matrix_sdk::test_utils::wiremock::matchers::path_regex;
        use matrix_sdk::test_utils::wiremock::{Mock, Request, ResponseTemplate};
        use std::time::Duration;

        let server = MatrixMockServer::new().await;
        let client = server.client_builder().build().await;
        Mock::given(path_regex("/upload$"))
            .respond_with(|request: &Request| {
                let number = *request.body.last().unwrap();
                // The first picture takes the longest.
                let delay = Duration::from_millis(10 * u64::from(10 - number));
                ResponseTemplate::new(200)
                    .set_body_json(json!({ "content_uri": format!("mxc://s/{number}") }))
                    .set_delay(delay)
            })
            .mount(server.server())
            .await;
        let dir = tempfile::tempdir().unwrap();
        let pictures = (0..6_u8).map(|number| {
            let path = dir.path().join(format!("{number}.png"));
            let mut data = b"\x89PNG\r\n\x1a\n".to_vec();
            data.push(number);
            // One is no picture at all.
            if number == 3 {
                data = b"text".to_vec();
            }
            std::fs::write(&path, data).unwrap();
            path
        });
        let paths: Vec<PathBuf> = pictures.collect();
        let (uploaded, failed) = upload_images(&client, &paths).await;
        let uploaded: Vec<_> = uploaded
            .iter()
            .map(|image| (&*image.name, &*image.uri))
            .collect();
        assert_eq!(
            uploaded,
            [
                ("0.png", "mxc://s/0"),
                ("1.png", "mxc://s/1"),
                ("2.png", "mxc://s/2"),
                ("4.png", "mxc://s/4"),
                ("5.png", "mxc://s/5"),
            ]
        );
        assert!(failed.unwrap().starts_with("3.png: "));
    }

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
    fn several_pictures_get_free_shortcodes_and_are_added_once() {
        let image = |name: &str, id: &str| Uploaded {
            name: name.into(),
            uri: format!("mxc://s/{id}"),
            info: StickerInfo::default(),
        };
        let pack = json!({ "images": { "cat": { "url": "mxc://s/old" } }, "x": 1 });
        let images = [
            image("cat.png", "1"),
            image("cat.gif", "2"),
            image("dog.png", "3"),
        ];
        let next = with_images(&pack, &images, PackUsage::Sticker).unwrap();
        let added: Vec<_> = pack_images(&next)
            .into_iter()
            .map(|image| (image.mxc_uri, image.shortcode, image.usage))
            .collect();
        let sticker = |uri: &str, code: &str| (uri.into(), code.into(), PackUsage::Sticker);
        assert_eq!(
            added,
            [
                ("mxc://s/old".into(), "cat".into(), PackUsage::Both),
                sticker("mxc://s/1", "cat_2"),
                sticker("mxc://s/2", "cat_3"),
                sticker("mxc://s/3", "dog"),
            ]
        );
        assert_eq!(next["x"], 1);
        // Written once more, for example because the server had an older one.
        assert_eq!(
            with_images(&next, &images, PackUsage::Sticker).unwrap(),
            next
        );
        // The first pictures of a pack that does not exist yet.
        let first = with_images(&Value::Null, &images[..1], PackUsage::Both).unwrap();
        assert_eq!(pack_images(&first).len(), 1);
    }

    #[test]
    fn an_edited_picture_keeps_what_else_is_known_about_it() {
        let pack = json!({
            "pack": { "display_name": "Mine" },
            "images": {
                "cat": { "url": "mxc://s/c", "info": { "w": 1 }, "usage": ["sticker"] },
                "dog": { "url": "mxc://s/d" },
            },
        });
        let edit = |old, new| with_edited(&pack, old, new, PackUsage::Emoji);
        assert_eq!(
            edit("cat", "kitten").unwrap(),
            json!({
                "pack": { "display_name": "Mine" },
                "images": {
                    "kitten": { "url": "mxc://s/c", "info": { "w": 1 }, "usage": ["emoticon"] },
                    "dog": { "url": "mxc://s/d" },
                },
            })
        );
        // Only the use changes.
        let same = edit("cat", "cat").unwrap();
        assert_eq!(same["images"]["cat"]["usage"], json!(["emoticon"]));
        assert_eq!(same["images"].as_object().unwrap().len(), 2);
        for (old, new) in [("cat", "dog"), ("cat", "a b"), ("cat", ""), ("gone", "new")] {
            assert!(edit(old, new).is_err(), "{old} to {new:?}");
        }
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
