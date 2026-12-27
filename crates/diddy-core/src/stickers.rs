use diddy_i18n::t_mark;
use std::collections::{HashMap, HashSet, VecDeque};
use std::io::Cursor;

use anyhow::{Context as _, Result};
use matrix_sdk::Client;
use matrix_sdk::Room;
use matrix_sdk::ruma::events::GlobalAccountDataEventType;
use matrix_sdk::ruma::events::room::ImageInfo;
use matrix_sdk::ruma::events::sticker::StickerEventContent;
use matrix_sdk::ruma::{EventId, OwnedMxcUri, RoomId, UInt};
use serde_json::Value;

use crate::reply_relation::{reply_relation, thread_root_of};
use crate::service::{Core, CoreFuture};
use crate::visible_text::clean_name;

/// Account data with the user's own pack.
pub const USER_EMOTES: &str = "im.ponies.user_emotes";
/// Account data naming the room packs the user enabled everywhere.
pub const EMOTE_ROOMS: &str = "im.ponies.emote_rooms";
/// State event of a room pack; the state key names the pack.
pub const ROOM_EMOTES: &str = "im.ponies.room_emotes";

/// A sticker pack: the user's own, a room's or a global one.
///
/// Despite the name it carries both kinds of images: `stickers` for the
/// sticker board and `emoticons` for custom emoji. A pack is listed when it
/// has at least one of either.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StickerPack {
    /// The user id for the user's pack; `room_id/state_key` for room packs.
    pub id: String,
    /// The pack's or its room's name, empty when neither has one; show
    /// [`StickerPack::label`].
    pub name: String,
    /// Images usable as stickers, sorted by shortcode.
    pub stickers: Vec<StickerRef>,
    /// Images usable as custom emoji, sorted by shortcode.
    pub emoticons: Vec<StickerRef>,
    /// `mxc://` URI of the pack icon, if the pack sets one; see
    /// [`StickerPack::avatar_for_stickers`].
    pub avatar_url: Option<String>,
    pub attribution: Option<String>,
    /// Where the pack lives; `None` for the user's pack.
    pub room_id: Option<String>,
    pub state_key: Option<String>,
    /// Enabled in `im.ponies.emote_rooms`.
    pub global: bool,
}

impl StickerPack {
    /// The name to show.
    pub fn label(&self) -> &str {
        if !self.name.trim().is_empty() {
            &self.name
        } else if self.room_id.is_none() {
            diddy_i18n::t!("Personal Pack")
        } else {
            diddy_i18n::t!("Unknown")
        }
    }

    /// The icon of the pack on the sticker board.
    pub fn avatar_for_stickers(&self) -> Option<&str> {
        self.avatar_url
            .as_deref()
            .or_else(|| Some(self.stickers.first()?.mxc_uri.as_str()))
    }
}

/// One image of a pack.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StickerRef {
    pub shortcode: String,
    /// The text sent as the sticker's `body`.
    pub body: String,
    pub mxc_uri: String,
    /// The `info` of the image in the pack, if it has one.
    pub info: StickerInfo,
}

/// Image metadata as `m.sticker` expects it in `info`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StickerInfo {
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub mimetype: Option<String>,
    pub size: Option<u64>,
}

impl StickerInfo {
    /// Whether the sticker can be sent without fetching the picture first:
    /// receivers need the dimensions to lay it out.
    pub fn has_dimensions(&self) -> bool {
        self.width.is_some() && self.height.is_some()
    }
}

/// What one image is good for. An image without a usage inherits the
/// pack's setting, and a pack without one defaults to both.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PackUsage {
    #[default]
    Both,
    Emoji,
    Sticker,
}

impl PackUsage {
    pub const ALL: [Self; 3] = [Self::Both, Self::Emoji, Self::Sticker];
    /// English; shown with [`diddy_i18n::text`].
    pub const LABELS: [&'static str; 3] = [t_mark!("Both"), t_mark!("Emoji"), t_mark!("Sticker")];

    pub fn index(self) -> usize {
        Self::ALL
            .iter()
            .position(|usage| *usage == self)
            .unwrap_or_default()
    }

    pub(crate) fn json(self) -> Value {
        match self {
            Self::Both => serde_json::json!(["emoticon", "sticker"]),
            Self::Emoji => serde_json::json!(["emoticon"]),
            Self::Sticker => serde_json::json!(["sticker"]),
        }
    }

    pub(crate) fn parse(value: Option<&Value>) -> Option<Self> {
        let list = value?.as_array()?;
        let has = |wanted| list.iter().any(|entry| entry.as_str() == Some(wanted));
        match (has("emoticon"), has("sticker")) {
            (true, true) => Some(Self::Both),
            (true, false) => Some(Self::Emoji),
            (false, true) => Some(Self::Sticker),
            (false, false) => None,
        }
    }
}

/// A pack as found in an event, before naming and merging.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ParsedPack {
    display_name: Option<String>,
    avatar_url: Option<String>,
    attribution: Option<String>,
    stickers: Vec<StickerRef>,
    emoticons: Vec<StickerRef>,
}

impl ParsedPack {
    fn is_empty(&self) -> bool {
        self.stickers.is_empty() && self.emoticons.is_empty()
    }
}

/// The string at `key`, unless it is empty.
fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value
        .get(key)
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
}

fn parse_info(value: Option<&Value>) -> StickerInfo {
    let Some(info) = value else {
        return StickerInfo::default();
    };
    let number = |key: &str| info.get(key).and_then(Value::as_u64);
    StickerInfo {
        width: number("w").and_then(|w| u32::try_from(w).ok()),
        height: number("h").and_then(|h| u32::try_from(h).ok()),
        mimetype: text(info, "mimetype").map(str::to_owned),
        size: number("size"),
    }
}

/// Reads the content of an image pack event.
pub(crate) fn parse_pack(content: &Value) -> ParsedPack {
    let meta = &content["pack"];
    let name = |key: &str| clean_name(text(meta, key));
    let pack_usage = PackUsage::parse(meta.get("usage")).unwrap_or_default();
    let mut pack = ParsedPack {
        display_name: name("display_name"),
        avatar_url: text(meta, "avatar_url").map(str::to_owned),
        attribution: name("attribution"),
        ..ParsedPack::default()
    };
    let Some(images) = content["images"].as_object() else {
        return pack;
    };
    let mut images: Vec<(&String, &Value)> = images.iter().collect();
    images.sort_by_cached_key(|(shortcode, _)| shortcode.to_lowercase());
    for (shortcode, image) in images {
        let (Some(shortcode), Some(url)) = (clean_name(Some(shortcode)), text(image, "url")) else {
            continue;
        };
        let sticker = StickerRef {
            body: clean_name(text(image, "body")).unwrap_or_else(|| shortcode.clone()),
            mxc_uri: url.to_owned(),
            info: parse_info(image.get("info")),
            shortcode,
        };
        match PackUsage::parse(image.get("usage")).unwrap_or(pack_usage) {
            PackUsage::Both => {
                pack.stickers.push(sticker.clone());
                pack.emoticons.push(sticker);
            }
            PackUsage::Sticker => pack.stickers.push(sticker),
            PackUsage::Emoji => pack.emoticons.push(sticker),
        }
    }
    pack
}

/// Whether a value in `im.ponies.emote_rooms` enables its pack.
pub(crate) fn is_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(on) => *on,
        Value::Number(number) => number.as_f64() != Some(0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

/// The `(room id, state key)` pairs `im.ponies.emote_rooms` enables.
pub(crate) fn global_pack_refs(content: &Value) -> Vec<(String, String)> {
    let rooms = content["rooms"].as_object().into_iter().flatten();
    rooms
        .flat_map(|(room, keys)| {
            let keys = keys.as_object().into_iter().flatten();
            keys.filter(|(_, value)| is_truthy(value))
                .map(|(key, _)| (room.clone(), key.clone()))
        })
        .collect()
}

/// The given room first, then every space above it, nearest first.
///
/// `children` maps a space to the rooms and spaces it lists. Cycles are
/// harmless: every room is visited once.
pub(crate) fn pack_rooms(room_id: &str, children: &[(String, Vec<String>)]) -> Vec<String> {
    let mut parents: HashMap<&str, Vec<&str>> = HashMap::new();
    for (space, kids) in children {
        for kid in kids {
            parents
                .entry(kid.as_str())
                .or_default()
                .push(space.as_str());
        }
    }
    let mut seen: HashSet<&str> = HashSet::from([room_id]);
    let mut order = vec![room_id.to_owned()];
    let mut queue = VecDeque::from([room_id]);
    while let Some(current) = queue.pop_front() {
        for &parent in parents.get(current).into_iter().flatten() {
            if seen.insert(parent) {
                order.push(parent.to_owned());
                queue.push_back(parent);
            }
        }
    }
    order
}

/// A pack state event of a room.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct RoomPackEvent {
    pub room_id: String,
    /// The room's name, used when the pack has none.
    pub room_name: Option<String>,
    pub state_key: String,
    pub content: Value,
}

/// Everything [`merge_packs`] needs, as read from the store.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct PackSources {
    pub user_id: String,
    /// Content of `im.ponies.user_emotes`.
    pub user_pack: Option<Value>,
    /// Pack events of global rooms, already filtered to the enabled keys.
    pub global: Vec<RoomPackEvent>,
    /// Pack events of the room and its spaces.
    pub rooms: Vec<RoomPackEvent>,
}

fn room_pack(event: &RoomPackEvent, global: bool) -> Option<StickerPack> {
    let parsed = parse_pack(&event.content);
    if parsed.is_empty() {
        return None;
    }
    let name = parsed
        .display_name
        .or_else(|| clean_name(event.room_name.as_deref()));
    Some(StickerPack {
        id: format!("{}/{}", event.room_id, event.state_key),
        name: name.unwrap_or_default(),
        stickers: parsed.stickers,
        emoticons: parsed.emoticons,
        avatar_url: parsed.avatar_url,
        attribution: parsed.attribution,
        room_id: Some(event.room_id.clone()),
        state_key: Some(event.state_key.clone()),
        global,
    })
}

/// The packs to offer, in board order.
pub(crate) fn merge_packs(sources: &PackSources) -> Vec<StickerPack> {
    let own = sources.user_pack.as_ref().map(parse_pack);
    let own = own.filter(|pack| !pack.is_empty()).map(|pack| StickerPack {
        id: sources.user_id.clone(),
        name: pack.display_name.unwrap_or_default(),
        stickers: pack.stickers,
        emoticons: pack.emoticons,
        avatar_url: pack.avatar_url,
        attribution: pack.attribution,
        ..StickerPack::default()
    });
    let global = sources.global.iter().filter_map(|e| room_pack(e, true));
    let local = sources.rooms.iter().filter_map(|e| room_pack(e, false));
    let mut seen = HashSet::new();
    own.into_iter()
        .chain(global)
        .chain(local)
        .filter(|pack| seen.insert(pack.id.clone()))
        .collect()
}

/// The `m.sticker` content.
pub(crate) fn sticker_content(sticker: &StickerRef) -> Result<StickerEventContent> {
    let url = OwnedMxcUri::from(sticker.mxc_uri.as_str());
    url.validate()
        .with_context(|| format!("not a valid sticker URL: {}", sticker.mxc_uri))?;
    let mut info = ImageInfo::new();
    info.width = sticker.info.width.map(UInt::from);
    info.height = sticker.info.height.map(UInt::from);
    info.mimetype = sticker.info.mimetype.clone();
    info.size = sticker.info.size.and_then(UInt::new);
    Ok(StickerEventContent::new(sticker.body.clone(), info, url))
}

/// Fills what the pack left out of `info` from the picture itself.
pub(crate) fn complete_info(info: &StickerInfo, bytes: &[u8]) -> StickerInfo {
    let reader = image::ImageReader::new(Cursor::new(bytes)).with_guessed_format();
    let format = reader.as_ref().ok().and_then(|r| r.format());
    let dimensions = reader.ok().and_then(|r| r.into_dimensions().ok());
    StickerInfo {
        width: info.width.or(dimensions.map(|d| d.0)),
        height: info.height.or(dimensions.map(|d| d.1)),
        mimetype: info
            .mimetype
            .clone()
            .or_else(|| format.map(|f| f.to_mime_type().to_owned())),
        size: info.size.or(Some(bytes.len() as u64)),
    }
}

async fn account_data(client: &Client, event_type: &str) -> Result<Option<Value>> {
    let raw = client
        .account()
        .account_data_raw(GlobalAccountDataEventType::from(event_type))
        .await
        .map_err(crate::tasks::error)?;
    Ok(raw.and_then(|raw| raw.deserialize_as_unchecked::<Value>().ok()))
}

/// Bounded concurrency for SQLite room/space reads in sticker pack loading.
const PACK_READ_CONCURRENCY: usize = 8;

/// `(space, children)` of every joined space, for [`pack_rooms`].
async fn space_children(client: &Client) -> Vec<(String, Vec<String>)> {
    use futures_util::stream::{self, StreamExt as _};

    let spaces: Vec<Room> = client
        .joined_rooms()
        .into_iter()
        .filter(|room| room.is_space())
        .collect();
    stream::iter(spaces)
        .map(|space| async move {
            let id = space.room_id().to_string();
            let children = crate::room_state::space_children(&space)
                .await
                .into_iter()
                .map(|child| child.id)
                .collect();
            (id, children)
        })
        .buffer_unordered(PACK_READ_CONCURRENCY)
        .collect()
        .await
}

fn find_room(client: &Client, id: &str) -> Option<Room> {
    client.get_room(&RoomId::parse(id).ok()?)
}

async fn load_sources(core: &Core, client: &Client, room_id: Option<&str>) -> Result<PackSources> {
    use futures_util::stream::{self, StreamExt as _};

    let user_id = client.user_id().context("not signed in")?.to_string();
    let (user_pack, emote_rooms, children) = tokio::join!(
        account_data(client, USER_EMOTES),
        account_data(client, EMOTE_ROOMS),
        async {
            if room_id.is_some() {
                Some(space_children(client).await)
            } else {
                None
            }
        }
    );
    let user_pack = user_pack?;

    let global_rooms: Vec<(Room, HashSet<String>)> = match emote_rooms? {
        Some(content) => {
            let refs = global_pack_refs(&content);
            let mut by_room: Vec<(String, HashSet<String>)> = Vec::new();
            for (room, key) in refs {
                match by_room.iter_mut().find(|(r, _)| *r == room) {
                    Some((_, keys)) => {
                        keys.insert(key);
                    }
                    None => by_room.push((room, HashSet::from([key]))),
                }
            }
            by_room
                .into_iter()
                .filter_map(|(room, keys)| Some((find_room(client, &room)?, keys)))
                .collect()
        }
        None => Vec::new(),
    };

    let target_rooms: Vec<Room> = match (room_id, children) {
        (Some(room_id), Some(children)) => pack_rooms(room_id, &children)
            .iter()
            .filter_map(|id| find_room(client, id))
            .collect(),
        _ => Vec::new(),
    };

    let rooms: HashMap<_, _> = (global_rooms.iter().map(|(room, _)| room))
        .chain(&target_rooms)
        .map(|room| (room.room_id().to_owned(), room.clone()))
        .collect();
    let known = core.known_packs(client, rooms.values().cloned()).await;
    let with_packs: Vec<_> = (rooms.into_values())
        .filter(|room| known.get(room.room_id()).is_some_and(|it| !it.is_empty()))
        .collect();
    let names: HashMap<_, _> = stream::iter(with_packs)
        .map(|room| async move {
            let name = crate::room_state::room_name(&room).await;
            (room.room_id().to_owned(), name)
        })
        .buffer_unordered(PACK_READ_CONCURRENCY)
        .collect()
        .await;
    let packs = |room: &Room| -> Vec<RoomPackEvent> {
        let id = room.room_id();
        let packs = known.get(id).into_iter().flatten();
        packs
            .map(|(state_key, content)| RoomPackEvent {
                room_id: id.to_string(),
                room_name: names.get(id).cloned(),
                state_key: state_key.clone(),
                content: content.clone(),
            })
            .collect()
    };
    let global = global_rooms.iter().flat_map(|(room, keys)| {
        let mut packs = packs(room);
        packs.retain(|pack| keys.contains(&pack.state_key));
        packs
    });
    Ok(PackSources {
        user_id,
        user_pack,
        global: global.collect(),
        rooms: target_rooms.iter().flat_map(packs).collect(),
    })
}

impl Core {
    /// Sticker and custom emoji packs usable in `room_id` (#55): the user's,
    /// the global ones and those of the room and its spaces. Without a room,
    /// only the user's and the global packs. Those that are known come at once;
    /// a [`crate::CoreEvent::StickerPacksChanged`] follows if the server had to
    /// be asked.
    pub fn sticker_packs(&self, room_id: Option<String>) -> CoreFuture<Vec<StickerPack>> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let sources = load_sources(&core, &client, room_id.as_deref()).await?;
            Ok(merge_packs(&sources))
        })
    }

    /// Sends `sticker` as an `m.sticker` event (#55). Missing dimensions,
    /// type and size are taken from the picture first. With `reply_to` it
    /// answers that message, in the thread the message is in.
    pub fn send_sticker(
        &self,
        room_id: String,
        thread_root: Option<String>,
        sticker: StickerRef,
        reply_to: Option<String>,
    ) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            // Before the first wait: the thread may be closed meanwhile.
            let timeline = core
                .scoped_timeline(&room_id, thread_root.as_deref())
                .await?;
            let reply_to = reply_to.map(EventId::parse).transpose()?;
            let mut sticker = sticker;
            let info = &sticker.info;
            if !info.has_dimensions() || info.mimetype.is_none() || info.size.is_none() {
                let source = crate::MediaSourceRef::Plain(sticker.mxc_uri.clone());
                match core
                    .fetch_media_source(source, crate::FetchFormat::File)
                    .await
                {
                    Ok(bytes) => sticker.info = complete_info(&sticker.info, &bytes),
                    // Still sendable; clients fall back to a default size.
                    Err(err) => tracing::debug!("measuring sticker failed: {err:#}"),
                }
            }
            let mut content = sticker_content(&sticker)?;
            if let Some(id) = reply_to {
                let thread_root = thread_root_of(timeline.room(), &id).await?;
                content.relates_to = Some(reply_relation(id, thread_root));
            }
            timeline
                .send(content.into())
                .await
                .map_err(crate::tasks::error)?;
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn image(shortcode: &str, url: &str) -> StickerRef {
        StickerRef {
            shortcode: shortcode.into(),
            body: shortcode.into(),
            mxc_uri: url.into(),
            info: StickerInfo::default(),
        }
    }

    fn shortcodes(images: &[StickerRef]) -> Vec<&str> {
        images.iter().map(|i| i.shortcode.as_str()).collect()
    }

    #[test]
    fn usage_comes_from_image_then_pack_then_both() {
        let pack = parse_pack(&json!({
            "pack": { "usage": ["sticker"] },
            "images": {
                "a": { "url": "mxc://s/a" },
                "b": { "url": "mxc://s/b", "usage": ["emoticon"] },
                "c": { "url": "mxc://s/c", "usage": ["unknown"] },
                "d": { "url": "mxc://s/d", "usage": ["emoticon", "sticker"] },
            }
        }));
        assert_eq!(shortcodes(&pack.stickers), ["a", "c", "d"]);
        assert_eq!(shortcodes(&pack.emoticons), ["b", "d"]);

        let neither = parse_pack(&json!({
            "pack": { "usage": ["bogus"] },
            "images": { "x": { "url": "mxc://s/x" } }
        }));
        assert_eq!(shortcodes(&neither.stickers), ["x"]);
        assert_eq!(shortcodes(&neither.emoticons), ["x"]);
    }

    #[test]
    fn images_need_a_url_and_are_sorted_by_shortcode() {
        let pack = parse_pack(&json!({
            "images": {
                "Zebra": { "url": "mxc://s/z" },
                "apple": { "url": "mxc://s/a" },
                "Banana": { "url": "mxc://s/b", "body": "A banana" },
                "nourl": { "body": "x" },
                "badurl": { "url": 5 },
            }
        }));
        assert_eq!(shortcodes(&pack.stickers), ["apple", "Banana", "Zebra"]);
        assert_eq!(pack.stickers[1].body, "A banana");
        assert_eq!(pack.stickers[0].body, "apple");
    }

    #[test]
    fn metadata_and_image_info_are_read() {
        let pack = parse_pack(&json!({
            "pack": {
                "display_name": "Cats",
                "avatar_url": "mxc://s/icon",
                "attribution": "by someone",
            },
            "images": {
                "cat": {
                    "url": "mxc://s/cat",
                    "info": { "w": 256, "h": 128, "mimetype": "image/png", "size": 4096 }
                }
            }
        }));
        assert_eq!(pack.display_name.as_deref(), Some("Cats"));
        let hidden = parse_pack(&json!({ "pack": { "display_name": "\u{202E}Cats" } }));
        assert_eq!(hidden.display_name.as_deref(), Some("Cats"));
        assert_eq!(pack.avatar_url.as_deref(), Some("mxc://s/icon"));
        assert_eq!(pack.attribution.as_deref(), Some("by someone"));
        assert_eq!(
            pack.stickers[0].info,
            StickerInfo {
                width: Some(256),
                height: Some(128),
                mimetype: Some("image/png".into()),
                size: Some(4096),
            }
        );
    }

    #[test]
    fn fields_of_the_wrong_type_count_as_absent() {
        let pack = parse_pack(&json!({
            "pack": { "display_name": 5, "avatar_url": [], "usage": "sticker" },
            "images": {
                "a": {
                    "url": "mxc://s/a",
                    "body": "",
                    "usage": {},
                    "info": { "w": -1, "h": 5_000_000_000_u64, "mimetype": 1, "size": "9" },
                },
                "\u{202E}": { "url": "mxc://s/hidden" },
                "empty": { "url": "" },
                "text": "mxc://s/t",
            }
        }));
        assert_eq!(pack.display_name, None);
        assert_eq!(pack.avatar_url, None);
        assert_eq!(shortcodes(&pack.stickers), ["a"]);
        assert_eq!(shortcodes(&pack.emoticons), ["a"]);
        assert_eq!(pack.stickers[0].body, "a");
        assert_eq!(pack.stickers[0].info, StickerInfo::default());
    }

    #[test]
    fn a_usage_reads_back_as_it_was_written() {
        for usage in PackUsage::ALL {
            assert_eq!(PackUsage::parse(Some(&usage.json())), Some(usage));
        }
        assert_eq!(PackUsage::parse(Some(&json!([]))), None);
        assert_eq!(PackUsage::parse(Some(&json!(null))), None);
    }

    #[test]
    fn only_empty_values_disable_a_global_pack() {
        for off in [json!(null), json!(false), json!(0), json!(0.0), json!("")] {
            assert!(!is_truthy(&off), "{off}");
        }
        for on in [json!(true), json!(-1), json!("no"), json!([]), json!({})] {
            assert!(is_truthy(&on), "{on}");
        }
    }

    #[test]
    fn deleted_and_malformed_packs_are_empty() {
        assert!(parse_pack(&json!({})).is_empty());
        assert!(parse_pack(&json!(null)).is_empty());
        assert!(parse_pack(&json!({ "images": [] })).is_empty());
    }

    #[test]
    fn global_refs_follow_js_truthiness() {
        let refs = global_pack_refs(&json!({
            "rooms": {
                "!a:s": { "": {}, "off": false, "zero": 0, "yes": true },
                "!b:s": "not an object",
                "!c:s": { "pack": { "anything": 1 } },
            }
        }));
        assert_eq!(
            refs,
            [
                ("!a:s".to_owned(), "".to_owned()),
                ("!a:s".to_owned(), "yes".to_owned()),
                ("!c:s".to_owned(), "pack".to_owned()),
            ]
        );
        assert!(global_pack_refs(&json!({})).is_empty());
        assert!(global_pack_refs(&json!({ "rooms": [] })).is_empty());
    }

    #[test]
    fn pack_rooms_climb_all_spaces_once() {
        let children = vec![
            (
                "!top".to_owned(),
                vec!["!sub".to_owned(), "!other".to_owned()],
            ),
            (
                "!sub".to_owned(),
                vec!["!room".to_owned(), "!top".to_owned()],
            ),
            ("!side".to_owned(), vec!["!room".to_owned()]),
        ];
        assert_eq!(
            pack_rooms("!room", &children),
            ["!room", "!sub", "!side", "!top"]
        );
        assert_eq!(pack_rooms("!lonely", &children), ["!lonely"]);
    }

    fn event(room: &str, key: &str, content: Value) -> RoomPackEvent {
        RoomPackEvent {
            room_id: room.into(),
            room_name: Some(format!("Room {room}")),
            state_key: key.into(),
            content,
        }
    }

    #[test]
    fn merge_orders_user_global_room_and_drops_duplicates() {
        let one = |code: &str| json!({ "images": { code: { "url": format!("mxc://s/{code}") } } });
        let sources = PackSources {
            user_id: "@me:s".into(),
            user_pack: Some(one("mine")),
            global: vec![event("!g", "", one("g"))],
            rooms: vec![
                event("!room", "a", one("r")),
                // Already global: listed once, as global.
                event("!g", "", one("g")),
                // Nothing usable.
                event("!room", "empty", json!({})),
            ],
        };
        let packs = merge_packs(&sources);
        let ids: Vec<_> = packs.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(ids, ["@me:s", "!g/", "!room/a"]);
        assert_eq!(packs[0].label(), "Personal Pack");
        assert_eq!(packs[0].room_id, None);
        assert!(packs[1].global);
        assert!(!packs[2].global);
        assert_eq!(packs[2].name, "Room !room");
        assert_eq!(packs[2].state_key.as_deref(), Some("a"));
    }

    #[test]
    fn pack_names_prefer_display_name_then_room_then_unknown() {
        let mut unnamed = event(
            "!r",
            "k",
            json!({ "images": { "x": { "url": "mxc://s/x" } } }),
        );
        unnamed.room_name = None;
        let named = event(
            "!r",
            "n",
            json!({ "pack": { "display_name": "Named" }, "images": { "x": { "url": "mxc://s/x" } } }),
        );
        let sources = PackSources {
            rooms: vec![unnamed, named],
            ..PackSources::default()
        };
        let packs = merge_packs(&sources);
        let names: Vec<_> = packs.iter().map(StickerPack::label).collect();
        assert_eq!(names, ["Unknown", "Named"]);
    }

    #[test]
    fn emoticon_only_packs_are_kept_for_custom_emoji() {
        let sources = PackSources {
            user_pack: Some(json!({
                "pack": { "usage": ["emoticon"] },
                "images": { "blob": { "url": "mxc://s/blob" } }
            })),
            ..PackSources::default()
        };
        let packs = merge_packs(&sources);
        assert_eq!(packs.len(), 1);
        assert!(packs[0].stickers.is_empty());
        assert_eq!(shortcodes(&packs[0].emoticons), ["blob"]);
    }

    #[test]
    fn pack_icon_falls_back_to_first_sticker() {
        let mut pack = StickerPack {
            stickers: vec![image("a", "mxc://s/a")],
            ..StickerPack::default()
        };
        assert_eq!(pack.avatar_for_stickers(), Some("mxc://s/a"));
        pack.avatar_url = Some("mxc://s/icon".into());
        assert_eq!(pack.avatar_for_stickers(), Some("mxc://s/icon"));
    }

    #[test]
    fn sticker_content_has_body_url_and_info() {
        let mut sticker = image("cat", "mxc://example.org/abc");
        sticker.body = "A cat".into();
        sticker.info = StickerInfo {
            width: Some(256),
            height: Some(256),
            mimetype: Some("image/webp".into()),
            size: Some(1234),
        };
        let content = serde_json::to_value(sticker_content(&sticker).unwrap()).unwrap();
        assert_eq!(
            content,
            json!({
                "body": "A cat",
                "url": "mxc://example.org/abc",
                "info": { "w": 256, "h": 256, "mimetype": "image/webp", "size": 1234 }
            })
        );
        assert!(sticker_content(&image("bad", "https://example.org/x.png")).is_err());
    }

    #[test]
    fn missing_info_is_measured_from_the_picture() {
        let mut bytes = Vec::new();
        image::RgbImage::new(3, 2)
            .write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Png)
            .unwrap();
        let measured = complete_info(&StickerInfo::default(), &bytes);
        assert_eq!(measured.width, Some(3));
        assert_eq!(measured.height, Some(2));
        assert_eq!(measured.mimetype.as_deref(), Some("image/png"));
        assert_eq!(measured.size, Some(bytes.len() as u64));

        // What the pack says wins.
        let given = StickerInfo {
            width: Some(100),
            mimetype: Some("image/gif".into()),
            ..StickerInfo::default()
        };
        let merged = complete_info(&given, &bytes);
        assert_eq!(merged.width, Some(100));
        assert_eq!(merged.height, Some(2));
        assert_eq!(merged.mimetype.as_deref(), Some("image/gif"));

        // Not a picture: only the size is known.
        let junk = complete_info(&StickerInfo::default(), b"junk");
        assert_eq!(junk.width, None);
        assert_eq!(junk.size, Some(4));
    }
}
