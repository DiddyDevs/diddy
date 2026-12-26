//! Room and space image packs and the account's favourite packs (MSC2545).
//! Read the current event from the server before editing it. Sliding sync
//! does not include custom state in the room store, so remember discovered
//! packs in the account's store for the emoji and sticker boards as well.

use std::collections::BTreeMap;
use std::path::PathBuf;

use anyhow::{Context as _, Result, bail, ensure};
use matrix_sdk::ruma::RoomId;
use matrix_sdk::ruma::api::client::state::{get_state_event_for_key, get_state_events};
use matrix_sdk::ruma::api::error::ErrorKind;
use matrix_sdk::ruma::events::StateEventType;
use matrix_sdk::{Client, Room, RoomState};
use serde_json::{Value, json};
use tokio::sync::Mutex;

use crate::account_lists::fetch;
use crate::service::{Core, CoreFuture};
use crate::stickers::{EMOTE_ROOMS, PackUsage, ROOM_EMOTES, StickerInfo, global_pack_refs};
use crate::user_pack::{
    PackImage, pack_images, shortcode_problem, upload_image, with_image, without_image,
};

static WRITES: Mutex<()> = Mutex::const_new(());
type Contents = BTreeMap<String, Value>;

#[derive(Clone, Debug)]
pub struct RoomPack {
    pub key: String,
    pub name: String,
    pub images: Vec<PackImage>,
}

#[derive(Clone, Debug)]
pub struct RoomPacks {
    pub can_edit: bool,
    pub packs: Vec<RoomPack>,
}

#[derive(Clone, Debug)]
pub struct GlobalPack {
    pub room_id: String,
    pub state_key: String,
    pub name: String,
}

pub enum PackChange {
    Create,
    /// Gives it another name. Its key stays, and with it the favourites.
    Rename(String),
    Delete,
    Add {
        shortcode: String,
        path: PathBuf,
        usage: PackUsage,
    },
    Edit {
        old: String,
        shortcode: String,
        usage: PackUsage,
    },
    Remove(String),
}

fn pack_name(key: &str, content: &Value, room: &str) -> String {
    content["pack"]["display_name"]
        .as_str()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .unwrap_or(if key.is_empty() { room } else { key })
        .to_owned()
}

/// A pack may be empty, but a removed one has nothing at all.
fn is_pack(content: &Value) -> bool {
    content["pack"].is_object() || content["images"].is_object()
}

fn editable_packs(contents: &Contents, room: &str) -> Vec<RoomPack> {
    let mut packs: Vec<_> = contents
        .iter()
        .filter(|(_, content)| is_pack(content))
        .map(|(key, content)| RoomPack {
            key: key.clone(),
            name: pack_name(key, content, room),
            images: pack_images(content),
        })
        .collect();
    packs.sort_by_cached_key(|pack| pack.name.to_lowercase());
    packs
}

/// A new pack's name is also its permanent state key. Existing packs may
/// have arbitrary keys, including the empty one.
fn changed_pack(
    current: &Value,
    key: &str,
    change: &PackChange,
    upload: Option<&(String, StickerInfo)>,
) -> Result<Value> {
    match change {
        PackChange::Create => {
            ensure!(
                !key.trim().is_empty()
                    && !key.starts_with('@')
                    && key.len() <= 255
                    && !key.chars().any(char::is_control),
                diddy_i18n::t!("Choose a pack name of up to 255 bytes that does not start with @.")
            );
            ensure!(
                current.is_null() || current.as_object().is_some_and(|obj| obj.is_empty()),
                diddy_i18n::t!("There is already a pack with this name.")
            );
            Ok(json!({"pack":{"display_name":key}, "images":{}}))
        }
        PackChange::Rename(name) => {
            let name = name.trim();
            ensure!(
                !name.is_empty() && name.len() <= 255 && !name.chars().any(char::is_control),
                diddy_i18n::t!("Choose a pack name of up to 255 bytes.")
            );
            ensure!(
                is_pack(current),
                diddy_i18n::t!("The pack no longer exists.")
            );
            let mut next = current.clone();
            if !next["pack"].is_object() {
                next["pack"] = json!({});
            }
            next["pack"]["display_name"] = json!(name);
            Ok(next)
        }
        // State cannot be taken back. Every client takes an empty pack for none.
        PackChange::Delete => {
            ensure!(
                is_pack(current),
                diddy_i18n::t!("The pack no longer exists.")
            );
            Ok(json!({}))
        }
        PackChange::Add {
            shortcode, usage, ..
        } => {
            ensure!(
                is_pack(current),
                diddy_i18n::t!("The pack no longer exists.")
            );
            let (uri, info) = upload.context(diddy_i18n::t!("The upload failed."))?;
            let mut next = with_image(current, shortcode, uri, info).map_err(anyhow::Error::msg)?;
            next["images"][shortcode]["usage"] = usage.json();
            Ok(next)
        }
        PackChange::Edit {
            old,
            shortcode,
            usage,
        } => {
            if let Some(problem) = shortcode_problem(shortcode) {
                bail!("{problem}");
            }
            let mut next = current.clone();
            let images = next["images"]
                .as_object_mut()
                .context(diddy_i18n::t!("The pack no longer exists."))?;
            ensure!(
                old == shortcode || !images.contains_key(shortcode),
                diddy_i18n::t!(
                    "There is already an emoji called :{{shortcode}}:.",
                    shortcode = shortcode
                )
            );
            let mut image = images
                .remove(old)
                .filter(Value::is_object)
                .context(diddy_i18n::t!("The image no longer exists."))?;
            image["usage"] = usage.json();
            images.insert(shortcode.to_owned(), image);
            Ok(next)
        }
        PackChange::Remove(code) => {
            without_image(current, code).context(diddy_i18n::t!("The image no longer exists."))
        }
    }
}

fn with_global_pack(current: &Value, room: &str, key: &str, enabled: bool) -> Result<Value> {
    let mut next = current.clone();
    if next.is_null() {
        next = json!({});
    }
    let rooms = next
        .as_object_mut()
        .context(diddy_i18n::t!("Invalid favourite packs."))?
        .entry("rooms")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .context(diddy_i18n::t!("Invalid favourite rooms."))?;
    let keys = rooms
        .entry(room)
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .context(diddy_i18n::t!("Invalid room packs."))?;
    if enabled {
        if !crate::stickers::is_truthy(&keys.get(key).cloned().unwrap_or_default()) {
            keys.insert(key.to_owned(), json!({}));
        }
    } else {
        keys.remove(key);
        if keys.is_empty() {
            rooms.remove(room);
        }
    }
    Ok(next)
}

fn joined_room(client: &Client, id: &str) -> Result<Room> {
    client
        .get_room(&RoomId::parse(id)?)
        .filter(|room| room.state() == RoomState::Joined)
        .context(diddy_i18n::t!("You are not in this room."))
}

async fn can_edit(room: &Room) -> bool {
    room.power_levels_or_default()
        .await
        .user_can_send_state(room.own_user_id(), StateEventType::from(ROOM_EMOTES))
}

fn cache_key(room: &Room) -> String {
    format!("diddy.room-packs.{}", room.room_id())
}

pub(crate) async fn cached_packs(room: &Room) -> Contents {
    room.client()
        .state_store()
        .get_custom_value(cache_key(room).as_bytes())
        .await
        .ok()
        .flatten()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

async fn remember(room: &Room, packs: &Contents) {
    if let Ok(bytes) = serde_json::to_vec(packs)
        && let Err(err) = room
            .client()
            .state_store()
            .set_custom_value_no_read(cache_key(room).as_bytes(), bytes)
            .await
    {
        tracing::warn!("Failed to cache the room packs: {err:#}");
    }
}

pub(crate) async fn fetch_pack(room: &Room, key: &str) -> Result<Value> {
    let request = get_state_event_for_key::v3::Request::new(
        room.room_id().to_owned(),
        ROOM_EMOTES.into(),
        key.to_owned(),
    );
    match room.client().send(request).await {
        Ok(response) => Ok(serde_json::from_str(response.into_content().json().get())?),
        Err(err) if err.client_api_error_kind() == Some(&ErrorKind::NotFound) => Ok(Value::Null),
        Err(err) => Err(crate::tasks::error(err)),
    }
}

impl Core {
    /// Enumerate all state keys only when the user explicitly browses this room.
    pub fn room_packs(&self, room_id: String) -> CoreFuture<RoomPacks> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let room = joined_room(&client, &room_id)?;
            let response = client
                .send(get_state_events::v3::Request::new(
                    room.room_id().to_owned(),
                ))
                .await
                .map_err(crate::tasks::error)?;
            let mut packs = Contents::new();
            for raw in response.room_state {
                if raw.get_field::<String>("type")?.as_deref() == Some(ROOM_EMOTES)
                    && let Some(key) = raw.get_field::<String>("state_key")?
                {
                    packs.insert(key, raw.get_field("content")?.unwrap_or_default());
                }
            }
            remember(&room, &packs).await;
            Ok(RoomPacks {
                can_edit: can_edit(&room).await,
                packs: editable_packs(&packs, &crate::room_state::room_name(&room).await),
            })
        })
    }

    pub fn change_room_pack(
        &self,
        room_id: String,
        key: String,
        change: PackChange,
    ) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let room = joined_room(&client, &room_id)?;
            ensure!(
                can_edit(&room).await,
                diddy_i18n::t!("You cannot manage emojis and stickers here.")
            );
            let upload = match &change {
                PackChange::Add {
                    path, shortcode, ..
                } => {
                    let before = fetch_pack(&room, &key).await?;
                    ensure!(
                        is_pack(&before),
                        diddy_i18n::t!("The pack no longer exists.")
                    );
                    ensure!(
                        before["images"].get(shortcode).is_none(),
                        diddy_i18n::t!(
                            "There is already an emoji called :{{shortcode}}:.",
                            shortcode = shortcode
                        )
                    );
                    if let Some(problem) = shortcode_problem(shortcode) {
                        bail!("{problem}");
                    }
                    Some(upload_image(&client, path.clone()).await?)
                }
                _ => None,
            };
            let _guard = WRITES.lock().await;
            let current = fetch_pack(&room, &key).await?;
            let next = changed_pack(&current, &key, &change, upload.as_ref())?;
            room.send_state_event_raw(ROOM_EMOTES, &key, next.clone())
                .await
                .map_err(crate::tasks::error)?;
            let mut packs = cached_packs(&room).await;
            packs.insert(key, next);
            remember(&room, &packs).await;
            Ok(())
        })
    }

    /// Keep unavailable favourites visible so they can be removed too.
    pub fn global_pack_rooms(&self) -> CoreFuture<Vec<GlobalPack>> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let mut result = Vec::new();
            for (room_id, state_key) in global_pack_refs(&fetch(&client, EMOTE_ROOMS).await?) {
                let name = match joined_room(&client, &room_id) {
                    Ok(room) => {
                        let contents = cached_packs(&room).await;
                        pack_name(
                            &state_key,
                            contents.get(&state_key).unwrap_or(&Value::Null),
                            &crate::room_state::room_name(&room).await,
                        )
                    }
                    Err(_) => pack_name(&state_key, &Value::Null, &room_id),
                };
                result.push(GlobalPack {
                    room_id,
                    state_key,
                    name,
                });
            }
            Ok(result)
        })
    }

    pub fn set_global_pack(
        &self,
        room_id: String,
        state_key: String,
        enabled: bool,
    ) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let change = move |current: &Value| {
                let next = with_global_pack(current, &room_id, &state_key, enabled)?;
                Ok((next != *current).then_some(next))
            };
            core.change_account_list(&client, EMOTE_ROOMS, change)
                .await?;
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn favourites_preserve_other_rooms_keys_and_extensions() {
        let start =
            json!({"rooms":{"!a:s":{"cats":{"source":1},"off":false},"!b:s":{"":{}}},"v":1});
        let next = with_global_pack(&start, "!a:s", "", true).unwrap();
        assert_eq!(next["rooms"]["!a:s"][""], json!({}));
        assert_eq!(with_global_pack(&next, "!a:s", "", false).unwrap(), start);
        assert_eq!(
            with_global_pack(&start, "!a:s", "cats", true).unwrap(),
            start
        );
        let removed = with_global_pack(&start, "!b:s", "", false).unwrap();
        assert!(removed["rooms"].get("!b:s").is_none());
        let enabled = with_global_pack(&start, "!a:s", "off", true).unwrap();
        assert!(global_pack_refs(&enabled).contains(&("!a:s".into(), "off".into())));
        assert!(with_global_pack(&json!({"rooms":[]}), "!a:s", "", true).is_err());
    }

    #[test]
    fn packs_are_created_empty_and_never_overwrite_an_existing_key() {
        let mut contents = Contents::new();
        let create = |key| changed_pack(&Value::Null, key, &PackChange::Create, None);
        assert!(create(" ").is_err());
        assert!(create("@reserved").is_err());
        contents.insert("Zoo".into(), create("Zoo").unwrap());
        contents.insert("gone".into(), json!({}));
        contents.insert("".into(), json!({"images":{}}));
        let packs = editable_packs(&contents, "Animals");
        assert_eq!(
            packs.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(),
            ["Animals", "Zoo"]
        );
        assert!(changed_pack(&contents["Zoo"], "Zoo", &PackChange::Create, None).is_err());
    }

    #[test]
    fn a_new_name_keeps_the_rest_of_the_pack() {
        let rename = |pack: &Value, name: &str| {
            changed_pack(pack, "cats", &PackChange::Rename(name.into()), None)
        };
        let start = json!({
            "pack": {"display_name": "Cats", "attribution": "me"},
            "images": {"cat": {"url": "mxc://s/c"}},
        });
        let mut renamed = rename(&start, " Big cats ").unwrap();
        assert_eq!(pack_name("cats", &renamed, "Room"), "Big cats");
        renamed["pack"]["display_name"] = json!("Cats");
        assert_eq!(renamed, start);
        // A pack that has only its images so far.
        let bare = json!({"images": {}});
        let renamed = rename(&bare, "Birds").unwrap();
        assert_eq!(pack_name("cats", &renamed, "Room"), "Birds");
        for name in ["", "  ", "two\nlines", &"x".repeat(256)] {
            assert!(rename(&start, name).is_err(), "{name:?}");
        }
        assert!(rename(&json!({}), "Birds").is_err());
    }

    #[test]
    fn a_deleted_pack_is_gone_and_its_name_is_free_again() {
        let start = json!({"pack": {"display_name": "Cats"}, "images": {}});
        let change = |pack: &Value, change| changed_pack(pack, "Cats", &change, None);
        let deleted = change(&start, PackChange::Delete).unwrap();
        let contents = Contents::from([("Cats".to_owned(), deleted.clone())]);
        assert!(editable_packs(&contents, "Room").is_empty());
        assert!(change(&deleted, PackChange::Delete).is_err());
        assert_eq!(change(&deleted, PackChange::Create).unwrap(), start);
    }

    #[test]
    fn edits_keep_image_metadata_and_usage_round_trips() {
        let start =
            json!({"pack":{"usage":["sticker"]},"images":{"old":{"url":"mxc://s/o","x":1}}});
        let add = PackChange::Add {
            shortcode: "new".into(),
            path: PathBuf::new(),
            usage: PackUsage::Emoji,
        };
        let added = changed_pack(
            &start,
            "",
            &add,
            Some(&("mxc://s/n".into(), StickerInfo::default())),
        )
        .unwrap();
        assert_eq!(pack_images(&added)[0].usage, PackUsage::Emoji);
        assert_eq!(pack_images(&added)[1].usage, PackUsage::Sticker);
        let rename = |name: &str| {
            changed_pack(
                &added,
                "",
                &PackChange::Edit {
                    old: "old".into(),
                    shortcode: name.into(),
                    usage: PackUsage::Both,
                },
                None,
            )
        };
        assert!(rename("new").is_err());
        assert!(rename("bad code").is_err());
        let renamed = rename("other").unwrap();
        assert_eq!(renamed["images"]["other"]["x"], 1);
        assert_eq!(pack_images(&renamed)[1].usage, PackUsage::Both);
        assert_eq!(
            changed_pack(&added, "", &PackChange::Remove("new".into()), None).unwrap(),
            start
        );
    }
}
