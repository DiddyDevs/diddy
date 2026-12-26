//! Room and space image packs and the account's favourite packs (MSC2545).
//! Read the current event from the server before editing it. How the emoji and
//! sticker boards know of the packs is in `service/packs.rs`.

use std::path::PathBuf;

use anyhow::{Context as _, Result, bail, ensure};
use matrix_sdk::ruma::RoomId;
use matrix_sdk::ruma::api::client::state::get_state_event_for_key;
use matrix_sdk::ruma::api::error::ErrorKind;
use matrix_sdk::ruma::events::StateEventType;
use matrix_sdk::{Client, Room, RoomState};
use serde_json::{Value, json};
use tokio::sync::Mutex;

use crate::account_lists::fetch;
use crate::service::packs::{Contents, is_pack};
use crate::service::{Core, CoreFuture};
use crate::stickers::{EMOTE_ROOMS, PackUsage, ROOM_EMOTES, global_pack_refs};
use crate::user_pack::{
    PackImage, Uploaded, pack_images, upload_images, with_edited, with_images, without_image,
};

static WRITES: Mutex<()> = Mutex::const_new(());

#[derive(Clone, Debug)]
pub struct RoomPack {
    pub key: String,
    pub name: String,
    /// Its own picture. Without one, the boards show its first image.
    pub avatar_url: Option<String>,
    /// Who made the images or where they come from, as free text.
    pub attribution: String,
    pub images: Vec<PackImage>,
}

impl RoomPack {
    /// What stands for the pack in a list, as on the boards.
    pub fn picture(&self) -> Option<&str> {
        self.avatar_url
            .as_deref()
            .or_else(|| self.images.first().map(|image| image.mxc_uri.as_str()))
    }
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
    /// Gives it a picture of its own, or takes that away.
    Picture(Option<PathBuf>),
    /// Says who made the images; an empty text says nothing.
    Attribution(String),
    Delete,
    Add {
        paths: Vec<PathBuf>,
        usage: PackUsage,
    },
    Edit {
        old: String,
        shortcode: String,
        usage: PackUsage,
    },
    Remove(String),
}

impl PackChange {
    /// The pictures to upload before the pack can change.
    fn uploads(&self) -> &[PathBuf] {
        match self {
            Self::Add { paths, .. } => paths,
            Self::Picture(path) => path.as_slice(),
            _ => &[],
        }
    }
}

/// What the pack says about itself under `field`, without white space around
/// it, unless that is nothing.
fn about(content: &Value, field: &str) -> Option<String> {
    crate::visible_text::clean_name(content["pack"][field].as_str())
        .map(|text| text.trim().to_owned())
}

/// The pack with `field` saying `value`, or without the field for `None`.
fn with_about(current: &Value, field: &str, value: Option<&str>) -> Result<Value> {
    ensure!(
        is_pack(current),
        diddy_i18n::t!("The pack no longer exists.")
    );
    let mut next = current.clone();
    if !next["pack"].is_object() {
        next["pack"] = json!({});
    }
    if let Some(pack) = next["pack"].as_object_mut() {
        match value {
            Some(value) => pack.insert(field.to_owned(), json!(value)),
            None => pack.remove(field),
        };
    }
    Ok(next)
}

fn pack_name(key: &str, content: &Value, room: &str) -> String {
    about(content, "display_name")
        .unwrap_or_else(|| if key.is_empty() { room } else { key }.to_owned())
}

fn editable_packs(contents: &Contents, room: &str) -> Vec<RoomPack> {
    let mut packs: Vec<_> = contents
        .iter()
        .filter(|(_, content)| is_pack(content))
        .map(|(key, content)| RoomPack {
            key: key.clone(),
            name: pack_name(key, content, room),
            avatar_url: about(content, "avatar_url"),
            attribution: about(content, "attribution").unwrap_or_default(),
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
    uploaded: &[Uploaded],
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
            with_about(current, "display_name", Some(name))
        }
        PackChange::Picture(_) => {
            let picture = uploaded.first().map(|picture| picture.uri.as_str());
            with_about(current, "avatar_url", picture)
        }
        PackChange::Attribution(text) => {
            let text = text.trim();
            with_about(current, "attribution", (!text.is_empty()).then_some(text))
        }
        // State cannot be taken back. Every client takes an empty pack for none.
        PackChange::Delete => {
            ensure!(
                is_pack(current),
                diddy_i18n::t!("The pack no longer exists.")
            );
            Ok(json!({}))
        }
        PackChange::Add { usage, .. } => {
            ensure!(
                is_pack(current),
                diddy_i18n::t!("The pack no longer exists.")
            );
            with_images(current, uploaded, *usage).map_err(anyhow::Error::msg)
        }
        PackChange::Edit {
            old,
            shortcode,
            usage,
        } => with_edited(current, old, shortcode, *usage).map_err(anyhow::Error::msg),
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
            let packs = core.load_packs(&room).await?;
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
            let (uploaded, failed) = match change.uploads() {
                [] => Default::default(),
                paths => {
                    ensure!(
                        is_pack(&fetch_pack(&room, &key).await?),
                        diddy_i18n::t!("The pack no longer exists.")
                    );
                    upload_images(&client, paths).await
                }
            };
            if uploaded.is_empty()
                && let Some(failed) = &failed
            {
                bail!("{failed}");
            }
            let _guard = WRITES.lock().await;
            let current = fetch_pack(&room, &key).await?;
            let next = changed_pack(&current, &key, &change, &uploaded)?;
            let sent = room
                .send_state_event_raw(ROOM_EMOTES, &key, next.clone())
                .await
                .map_err(crate::tasks::error)?;
            core.pack_sent(&room, key, &sent.event_id, next).await;
            failed.map_or(Ok(()), |failed| Err(anyhow::Error::msg(failed)))
        })
    }

    /// Keep unavailable favourites visible so they can be removed too.
    pub fn global_pack_rooms(&self) -> CoreFuture<Vec<GlobalPack>> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let favourites = global_pack_refs(&fetch(&client, EMOTE_ROOMS).await?);
            let rooms: Vec<_> = (favourites.iter())
                .filter_map(|(room_id, _)| joined_room(&client, room_id).ok())
                .collect();
            let known = core.known_packs(&client, rooms).await;
            let mut result = Vec::new();
            for (room_id, state_key) in favourites {
                let name = match joined_room(&client, &room_id) {
                    Ok(room) => {
                        let packs = known.get(room.room_id());
                        let content = packs.and_then(|packs| packs.get(&state_key));
                        pack_name(
                            &state_key,
                            content.unwrap_or(&Value::Null),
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
    use crate::stickers::StickerInfo;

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
        let create = |key| changed_pack(&Value::Null, key, &PackChange::Create, &[]);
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
        assert!(changed_pack(&contents["Zoo"], "Zoo", &PackChange::Create, &[]).is_err());
    }

    #[test]
    fn a_new_name_keeps_the_rest_of_the_pack() {
        let rename = |pack: &Value, name: &str| {
            changed_pack(pack, "cats", &PackChange::Rename(name.into()), &[])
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
    fn a_pack_gets_a_picture_and_says_where_it_is_from() {
        let start = json!({"pack": {"x": 1}, "images": {"cat": {"url": "mxc://s/c"}}});
        let shown = |content: &Value| {
            let contents = Contents::from([("cats".to_owned(), content.clone())]);
            editable_packs(&contents, "Room").remove(0)
        };
        assert_eq!(shown(&start).avatar_url, None);
        assert_eq!(shown(&start).picture(), Some("mxc://s/c"));
        assert_eq!(shown(&start).attribution, "");

        let uploaded = Uploaded {
            name: "face.png".into(),
            uri: "mxc://s/face".into(),
            info: StickerInfo::default(),
        };
        let set = PackChange::Picture(Some("face.png".into()));
        assert_eq!(set.uploads().len(), 1);
        let with_picture = changed_pack(&start, "cats", &set, &[uploaded]).unwrap();
        assert_eq!(shown(&with_picture).picture(), Some("mxc://s/face"));
        let credit = PackChange::Attribution(" Drawn by Mia ".into());
        let credited = changed_pack(&with_picture, "cats", &credit, &[]).unwrap();
        assert_eq!(shown(&credited).attribution, "Drawn by Mia");
        assert_eq!(shown(&credited).picture(), Some("mxc://s/face"));

        // Taking both away again leaves what was there before.
        let bare = changed_pack(&credited, "cats", &PackChange::Picture(None), &[]).unwrap();
        let bare = changed_pack(&bare, "cats", &PackChange::Attribution("  ".into()), &[]);
        assert_eq!(bare.unwrap(), start);
        assert!(changed_pack(&json!({}), "cats", &credit, &[]).is_err());
    }

    #[test]
    fn a_deleted_pack_is_gone_and_its_name_is_free_again() {
        let start = json!({"pack": {"display_name": "Cats"}, "images": {}});
        let change = |pack: &Value, change| changed_pack(pack, "Cats", &change, &[]);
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
            paths: Vec::new(),
            usage: PackUsage::Emoji,
        };
        let uploaded = Uploaded {
            name: "new.png".into(),
            uri: "mxc://s/n".into(),
            info: StickerInfo::default(),
        };
        let added = changed_pack(&start, "", &add, &[uploaded]).unwrap();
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
                &[],
            )
        };
        assert!(rename("new").is_err());
        assert!(rename("bad code").is_err());
        let renamed = rename("other").unwrap();
        assert_eq!(renamed["images"]["other"]["x"], 1);
        assert_eq!(pack_images(&renamed)[1].usage, PackUsage::Both);
        assert_eq!(
            changed_pack(&added, "", &PackChange::Remove("new".into()), &[]).unwrap(),
            start
        );
    }
}
