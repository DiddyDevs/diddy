use std::collections::HashSet;

use crate::retention::{all_expired, event_expired};
use anyhow::{Context, Result};
use matrix_sdk::room::{Messages, MessagesOptions};
use matrix_sdk::ruma::api::client::filter::{RoomEventFilter, UrlFilter};
use matrix_sdk::ruma::events::room::message::RoomMessageEventContent;
use matrix_sdk::ruma::{RoomId, UInt};
use matrix_sdk::{Room, RoomState};
use serde_json::Value;

use crate::encryption_service::with_backed_up_keys;
use crate::media_message::{MediaContent, MediaKind, map_media_message, spoiler_of};
use crate::service::{Core, CoreFuture};
use crate::timeline::EventContent;

/// Events asked for per request.
const PAGE_SIZE: u32 = 100;
/// A page without any media asks for older events this often before it gives
/// the user the say again.
const MAX_REQUESTS: usize = 5;
/// Maximum characters shown in a gallery row.
const MAX_NAME: usize = 300;

/// The kinds the overview tells apart.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RoomMediaKind {
    Pictures,
    Videos,
    Files,
}

impl RoomMediaKind {
    /// In the order the overview offers them.
    pub const ALL: [Self; 3] = [Self::Pictures, Self::Videos, Self::Files];

    /// Stickers and audio, voice messages included, are not listed.
    fn of(kind: MediaKind) -> Option<Self> {
        match kind {
            MediaKind::Image => Some(Self::Pictures),
            MediaKind::Video => Some(Self::Videos),
            MediaKind::File => Some(Self::Files),
            MediaKind::Sticker | MediaKind::Audio => None,
        }
    }
}

/// One picture, video or file that was sent to the room.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoomMediaItem {
    pub event_id: String,
    pub sender: String,
    /// When it was sent, milliseconds since the epoch.
    pub timestamp_ms: u64,
    pub kind: RoomMediaKind,
    /// Name, size, source and thumbnail, as the timeline has them.
    pub media: MediaContent,
    /// The sender gave no file name: [`MediaContent::filename`] is a
    /// stand-in for saving, and the list words it itself.
    pub unnamed: bool,
}

impl RoomMediaItem {
    /// The name the list shows.
    pub fn name(&self) -> &str {
        if self.unnamed {
            diddy_i18n::t!("Attachment")
        } else {
            let name = &self.media.filename;
            match name.char_indices().nth(MAX_NAME) {
                Some((end, _)) => &name[..end],
                None => name,
            }
        }
    }
}

/// One page of a room's media.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RoomMediaPage {
    /// Newest first.
    pub items: Vec<RoomMediaItem>,
    /// Where the next older page starts; `None` at the beginning of the room.
    pub next: Option<String>,
}

/// The entry for a (decrypted) event, if it is a picture, video or file that
/// still exists. Edits are not new media.
fn media_item(event: &Value) -> Option<RoomMediaItem> {
    if event["type"] != "m.room.message" || !event["unsigned"]["redacted_because"].is_null() {
        return None;
    }
    let content = &event["content"];
    if content["m.relates_to"]["rel_type"] == "m.replace" {
        return None;
    }
    let event_id = event["event_id"]
        .as_str()
        .filter(|id| id.starts_with('$'))?;
    // A redacted message has no content left and fails here too.
    let message: RoomMessageEventContent = serde_json::from_value(content.clone()).ok()?;
    let EventContent::Media(media) = map_media_message(&message.msgtype)? else {
        return None;
    };
    let mut media = *media;
    let kind = RoomMediaKind::of(media.kind)?;
    if !media.source.uri().starts_with("mxc://") {
        return None;
    }
    let name = media.filename.trim();
    let unnamed = name.is_empty();
    media.filename = if unnamed {
        "Attachment".to_owned()
    } else {
        name.to_owned()
    };
    media.spoiler = spoiler_of(content);
    Some(RoomMediaItem {
        event_id: event_id.to_owned(),
        sender: event["sender"].as_str().unwrap_or_default().to_owned(),
        timestamp_ms: event["origin_server_ts"].as_u64().unwrap_or(0),
        kind,
        media,
        unnamed,
    })
}

/// Adds a page to what is already listed: each event once, newest first.
pub fn merge_media(listed: &mut Vec<RoomMediaItem>, added: Vec<RoomMediaItem>) {
    let mut seen: HashSet<String> = listed.iter().map(|item| item.event_id.clone()).collect();
    listed.extend(
        added
            .into_iter()
            .filter(|item| seen.insert(item.event_id.clone())),
    );
    // Stable, so events of the same moment keep the server's order.
    listed.sort_by_key(|item| std::cmp::Reverse(item.timestamp_ms));
}

/// The items of one kind, in the order given.
pub fn media_of_kind(items: &[RoomMediaItem], kind: RoomMediaKind) -> Vec<&RoomMediaItem> {
    items.iter().filter(|item| item.kind == kind).collect()
}

/// Where to continue after a request that started at `from` and ended at
/// `end`. A server that hands out the same place again has nothing more.
pub(crate) fn next_token(from: Option<&str>, end: Option<String>) -> Option<String> {
    end.filter(|end| from != Some(end.as_str()))
}

/// The filter of the history request. In a room without encryption the
/// server can leave out everything that has no file; encryption cannot be
/// turned off again, so such a room has no encrypted events to miss.
pub(crate) fn history_filter(encrypted: bool) -> RoomEventFilter {
    let mut filter = RoomEventFilter::default();
    let mut types = vec!["m.room.message".to_owned()];
    if encrypted {
        types.push("m.room.encrypted".to_owned());
    } else {
        filter.url_filter = Some(UrlFilter::EventsWithUrl);
    }
    filter.types = Some(types);
    filter
}

async fn load_page(
    room: &Room,
    mut from: Option<String>,
    cutoff: Option<u64>,
) -> Result<RoomMediaPage> {
    let encrypted = room
        .latest_encryption_state()
        .await
        .map(|state| state.is_encrypted())
        .unwrap_or(true);
    let mut items = Vec::new();
    let mut asked = HashSet::new();
    for _ in 0..MAX_REQUESTS {
        let mut options = MessagesOptions::backward();
        options.limit = UInt::from(PAGE_SIZE);
        options.from = from.clone();
        options.filter = history_filter(encrypted);
        let Messages { end, chunk, .. } = room
            .messages(options)
            .await
            .map_err(crate::tasks::error)
            .context(diddy_i18n::t!("Could not load older messages."))?;
        let events: Vec<Value> = with_backed_up_keys(room, chunk, &mut asked)
            .await
            .iter()
            .filter_map(|event| serde_json::from_str(event.raw().json().get()).ok())
            .collect();
        let found = events
            .iter()
            .filter(|event| !event_expired(event, cutoff))
            .filter_map(media_item);
        merge_media(&mut items, found.collect());
        from = next_token(from.as_deref(), end);
        let times = events
            .iter()
            .filter_map(|event| event["origin_server_ts"].as_u64());
        if all_expired(times, cutoff) {
            from = None;
        }
        if !items.is_empty() || from.is_none() {
            break;
        }
    }
    Ok(RoomMediaPage { items, next: from })
}

impl Core {
    /// One page of the room's media, older than `from`; `None` starts at the
    /// newest message. The page can be empty
    /// and still have a `next` one.
    pub fn room_media(&self, room_id: String, from: Option<String>) -> CoreFuture<RoomMediaPage> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let room = client
                .get_room(&RoomId::parse(&room_id)?)
                .filter(|room| room.state() == RoomState::Joined)
                .context(diddy_i18n::t!("You are not in this room."))?;
            let cutoff = core.retention_cutoff(&room).await;
            load_page(&room, from, cutoff).await
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn event(id: &str, ts: u64, content: Value) -> Value {
        json!({
            "type": "m.room.message",
            "event_id": id,
            "sender": "@a:x.org",
            "origin_server_ts": ts,
            "content": content,
        })
    }

    fn picture(id: &str, ts: u64) -> Value {
        event(
            id,
            ts,
            json!({"msgtype": "m.image", "body": "cat.png", "url": "mxc://x.org/cat"}),
        )
    }

    fn item(id: &str, ts: u64) -> RoomMediaItem {
        media_item(&picture(id, ts)).unwrap()
    }

    fn ids(items: &[RoomMediaItem]) -> Vec<&str> {
        items.iter().map(|item| item.event_id.as_str()).collect()
    }

    #[test]
    fn pictures_videos_and_files_are_media() {
        for (msgtype, kind) in [
            ("m.image", RoomMediaKind::Pictures),
            ("m.video", RoomMediaKind::Videos),
            ("m.file", RoomMediaKind::Files),
        ] {
            let content = json!({"msgtype": msgtype, "body": "x", "url": "mxc://x.org/x"});
            let found = media_item(&event("$1", 5, content)).unwrap();
            assert_eq!(found.kind, kind);
            assert_eq!(found.sender, "@a:x.org");
            assert_eq!(found.timestamp_ms, 5);
            assert_eq!(found.media.source.uri(), "mxc://x.org/x");
        }
    }

    #[test]
    fn other_messages_are_not() {
        for content in [
            json!({"msgtype": "m.text", "body": "hi"}),
            json!({"msgtype": "m.audio", "body": "a", "url": "mxc://x.org/a"}),
            json!({"msgtype": "m.image", "body": "x", "url": "https://x.org/x.png"}),
            json!({"msgtype": "m.image", "body": "x"}),
            // What is left of a deleted message.
            json!({}),
        ] {
            assert_eq!(
                media_item(&event("$1", 0, content.clone())),
                None,
                "{content}"
            );
        }
    }

    #[test]
    fn edits_deleted_and_undecrypted_events_are_left_out() {
        let mut edit = picture("$1", 0);
        edit["content"]["m.relates_to"] = json!({"rel_type": "m.replace", "event_id": "$0"});
        let mut deleted = picture("$1", 0);
        deleted["unsigned"]["redacted_because"] = json!({"type": "m.room.redaction"});
        let mut locked = picture("$1", 0);
        locked["type"] = json!("m.room.encrypted");
        let local = picture("local-1", 0);
        for event in [edit, deleted, locked, local] {
            assert_eq!(media_item(&event), None, "{event}");
        }
    }

    #[test]
    fn encrypted_files_keep_their_keys_and_thumbnail() {
        let file = |url: &str| {
            json!({
                "url": url,
                "v": "v2",
                "key": {"kty": "oct", "key_ops": ["encrypt", "decrypt"], "alg": "A256CTR",
                        "k": "aWF6zKmHXvYmcQZEEDlQHXSf4uXs3oY4fbOnAJO3ByA", "ext": true},
                "iv": "w+sE15fzSc0AAAAAAAAAAA",
                "hashes": {"sha256": "47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU"},
            })
        };
        let content = json!({
            "msgtype": "m.video",
            "body": "clip.mp4",
            "file": file("mxc://x.org/video"),
            "info": {"size": 2000, "thumbnail_file": file("mxc://x.org/poster")},
        });
        let found = media_item(&event("$1", 0, content)).unwrap();
        assert!(found.media.source.is_encrypted());
        assert_eq!(found.media.source.uri(), "mxc://x.org/video");
        assert_eq!(found.media.size, Some(2000));
        let preview = found.media.preview.unwrap();
        assert_eq!(preview.source.uri(), "mxc://x.org/poster");
    }

    #[test]
    fn the_name_is_the_file_name_else_the_body() {
        let named = |extra: Value| {
            let mut content = json!({"msgtype": "m.file", "url": "mxc://x.org/f"});
            content
                .as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            media_item(&event("$1", 0, content)).unwrap()
        };
        assert_eq!(
            named(json!({"body": "Look", "filename": "plan.pdf"})).name(),
            "plan.pdf"
        );
        assert_eq!(named(json!({"body": " notes.txt "})).name(), "notes.txt");
        assert_eq!(named(json!({"body": "  "})).name(), "Attachment");
        let filename = format!("{}.webm", "🎥".repeat(500));
        let item = named(json!({"body": filename}));
        assert_eq!(item.name(), "🎥".repeat(MAX_NAME));
        assert_eq!(item.media.filename, filename);
    }

    #[test]
    fn pages_are_merged_newest_first_and_without_repeats() {
        let mut listed = vec![item("$c", 30), item("$b", 20)];
        merge_media(
            &mut listed,
            vec![
                item("$b", 20),
                item("$a", 10),
                item("$d", 40),
                item("$a", 10),
            ],
        );
        assert_eq!(ids(&listed), ["$d", "$c", "$b", "$a"]);
    }

    #[test]
    fn items_are_told_apart_by_kind() {
        let file = event(
            "$f",
            0,
            json!({"msgtype": "m.file", "body": "f", "url": "mxc://x.org/f"}),
        );
        let items = vec![item("$p", 0), media_item(&file).unwrap()];
        let of = |kind| -> Vec<&str> {
            media_of_kind(&items, kind)
                .into_iter()
                .map(|item| item.event_id.as_str())
                .collect()
        };
        assert_eq!(of(RoomMediaKind::Pictures), ["$p"]);
        assert_eq!(of(RoomMediaKind::Files), ["$f"]);
        assert!(of(RoomMediaKind::Videos).is_empty());
    }

    #[test]
    fn paging_stops_when_the_server_has_no_further_place() {
        let token = |text: &str| Some(text.to_owned());
        assert_eq!(next_token(None, token("t1")), token("t1"));
        assert_eq!(next_token(Some("t1"), token("t2")), token("t2"));
        assert_eq!(next_token(Some("t2"), token("t2")), None);
        assert_eq!(next_token(Some("t2"), None), None);
    }

    #[test]
    fn only_unencrypted_rooms_can_be_filtered_by_the_server() {
        let plain = history_filter(false);
        assert_eq!(plain.url_filter, Some(UrlFilter::EventsWithUrl));
        assert_eq!(plain.types, Some(vec!["m.room.message".to_owned()]));
        let encrypted = history_filter(true);
        assert_eq!(encrypted.url_filter, None);
        assert_eq!(encrypted.types.map(|types| types.len()), Some(2));
    }
}
