//! Pages of a room's history, read from the server: the timeline on screen stays as it is.

use std::collections::BTreeSet;
use std::time::Duration;

use anyhow::{Context as _, Result};
use futures_util::StreamExt as _;
use matrix_sdk::Room;
use matrix_sdk::deserialized_responses::TimelineEvent;
use matrix_sdk::room::MessagesOptions;
use matrix_sdk::ruma::api::client::filter::RoomEventFilter;
use matrix_sdk::ruma::events::room::MediaSource;
use matrix_sdk::ruma::{EventId, RoomId, UInt, UserId};
use serde::{Deserialize as _, Serialize};
use serde_json::Value;

use super::post::{EVENT_TYPES, Post, PostKind, settle};
use crate::media_message::{FetchFormat, MediaSourceRef};
use crate::service::{Core, CoreFuture, known_cutoff};
use crate::timeline::{distinct_users, member_profiles};
use crate::trust;

/// Rounds of asking for more when a page holds little that is a message.
const MAX_ROUNDS: usize = 10;
/// The largest page.
const MAX_PAGE: usize = 200;
/// How long the key backup may take to hand out a missing key.
const KEY_TIMEOUT: Duration = Duration::from_secs(8);

/// One page of the history, the oldest message first.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct PostPage {
    pub messages: Vec<Post>,
    /// Asks for the messages before these; missing at the start of the room.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next: Option<String>,
}

impl Core {
    /// The newest messages of a room, or those before `from` ([`PostPage::next`]): `limit` events
    /// at most, so fewer messages if some of them are reactions or edits. Nothing is marked as read.
    pub fn posts(
        &self,
        room_id: String,
        from: Option<String>,
        limit: usize,
    ) -> CoreFuture<PostPage> {
        let core = self.clone();
        self.run(async move {
            let room = core.room_of(&room_id).await?;
            let limit = limit.clamp(1, MAX_PAGE);
            let mut events = Vec::new();
            let mut next = from;
            for _ in 0..MAX_ROUNDS {
                let mut options = MessagesOptions::backward().from(next.as_deref());
                options.limit = UInt::try_from((limit - events.len()) as u64)?;
                let mut filter = RoomEventFilter::default();
                filter.types = Some(EVENT_TYPES.map(str::to_owned).to_vec());
                options.filter = filter;
                let page = room.messages(options).await?;
                let start = page.end.is_none() || page.end == next;
                next = page.end;
                events.extend(page.chunk);
                if start {
                    next = None;
                    break;
                }
                if events.len() >= limit {
                    break;
                }
            }
            events.reverse();
            fetch_keys(&room, &mut events).await;
            let ignored = core.ignored_users().await.unwrap_or_default();
            let cutoff = known_cutoff(&room).await;
            let mut posts = read_all(&room, &events).await;
            posts.retain(|post| {
                !ignored.contains(&post.sender_id)
                    && !crate::retention::is_expired(post.timestamp_ms, cutoff)
            });
            Ok(PostPage {
                messages: settle(posts),
                next,
            })
        })
    }

    /// One message.
    pub fn post(&self, room_id: String, event_id: String) -> CoreFuture<Post> {
        let core = self.clone();
        self.run(async move {
            let room = core.room_of(&room_id).await?;
            let event = room.event(&EventId::parse(&event_id)?, None).await?;
            let mut events = [event];
            fetch_keys(&room, &mut events).await;
            read_all(&room, &events)
                .await
                .pop()
                .context("this event is no message")
        })
    }

    /// Downloads the file of a message: its name and its contents.
    pub fn post_file(
        &self,
        room_id: String,
        event_id: String,
    ) -> CoreFuture<(String, std::sync::Arc<Vec<u8>>)> {
        let core = self.clone();
        self.run(async move {
            let room = core.room_of(&room_id).await?;
            let event = room.event(&EventId::parse(&event_id)?, None).await?;
            let mut events = [event];
            fetch_keys(&room, &mut events).await;
            let json: Value = events[0].raw().deserialize_as_unchecked()?;
            let me = room.own_user_id().as_str();
            let file = Post::read(&json, &room_id, me).and_then(|post| post.file);
            let source = json.get("content").and_then(source_of);
            let (file, source) = file.zip(source).context("this message has no file")?;
            let bytes = core.fetch_media_source(source, FetchFormat::File).await?;
            Ok((file.name, bytes))
        })
    }

    pub(super) async fn room_of(&self, room_id: &str) -> Result<Room> {
        self.client()
            .await?
            .get_room(&RoomId::parse(room_id)?)
            .context("unknown room")
    }
}

fn source_of(content: &Value) -> Option<MediaSourceRef> {
    let source = MediaSource::deserialize(content).ok()?;
    Some(MediaSourceRef::from_sdk(&source))
}

/// The messages among `events`, with the names of who wrote them.
pub(super) async fn read_all(room: &Room, events: &[TimelineEvent]) -> Vec<Post> {
    let me = room.own_user_id().as_str();
    let mut posts = Vec::with_capacity(events.len());
    for event in events {
        let Ok(json) = event.raw().deserialize_as_unchecked::<Value>() else {
            continue;
        };
        let Some(mut post) = Post::read(&json, room.room_id().as_str(), me) else {
            continue;
        };
        post.warning = warning(room, event, &post).await;
        posts.push(post);
    }
    let senders: Vec<_> = posts
        .iter()
        .filter_map(|post| UserId::parse(&post.sender_id).ok())
        .collect();
    let senders = distinct_users(senders.iter().map(|sender| &**sender));
    if let Some(profiles) = member_profiles(room, &senders).await {
        for post in &mut posts {
            post.sender_name = UserId::parse(&post.sender_id)
                .ok()
                .and_then(|id| profiles.get(&id))
                .and_then(|profile| profile.name.clone());
        }
    }
    posts
}

/// What the app marks a message for in red. Reactions and deletions are never encrypted.
async fn warning(room: &Room, event: &TimelineEvent, post: &Post) -> Option<&'static str> {
    let exempt = matches!(
        post.kind,
        PostKind::Reaction | PostKind::Deletion | PostKind::Deleted | PostKind::Unreadable
    );
    let warning = match event.encryption_info() {
        _ if exempt => None,
        Some(info) => trust::of_encryption(info),
        None => trust::of_clear(room, post.timestamp_ms).await,
    };
    warning
        .filter(|warning| warning.marks_message())
        .map(|warning| warning.reason.text())
}

/// Gets the keys of messages that cannot be read from the key backup and reads them again.
pub(super) async fn fetch_keys(room: &Room, events: &mut [TimelineEvent]) {
    let unreadable = |event: &TimelineEvent| {
        let content: Value = event.raw().get_field("content").ok()??;
        event.encryption_info().is_none().then_some(())?;
        Some(content.get("session_id")?.as_str()?.to_owned())
    };
    let sessions: BTreeSet<String> = events.iter().filter_map(unreadable).collect();
    if sessions.is_empty() {
        return;
    }
    let client = room.client();
    let backups = client.encryption().backups();
    let backups = &backups;
    let fetching =
        futures_util::stream::iter(&sessions).for_each_concurrent(4, |session| async move {
            let asked = backups.download_room_key(room.room_id(), session).await;
            if let Err(err) = asked {
                tracing::debug!("the key backup has no key for a message: {err}");
            }
        });
    if tokio::time::timeout(KEY_TIMEOUT, fetching).await.is_err() {
        tracing::debug!("the key backup takes too long");
    }
    let context = room.push_context().await.ok().flatten();
    for event in events {
        if unreadable(event).is_some()
            && let Ok(read) = room
                .decrypt_event(event.raw().cast_ref_unchecked(), context.as_ref())
                .await
        {
            *event = read;
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_file_is_found_encrypted_or_not() {
        let plain = source_of(&json!({ "url": "mxc://x/a", "body": "x" })).unwrap();
        assert_eq!(plain.uri(), "mxc://x/a");
        assert!(!plain.is_encrypted());
        let file = json!({
            "url": "mxc://x/b",
            "v": "v2",
            "iv": "w+sE15fzSc0AAAAAAAAAAA",
            "hashes": { "sha256": "fdSLu/YkRx3Wyh3KQabP3rd6+SFiKg5lsJZQHtkSAYA" },
            "key": {
                "alg": "A256CTR",
                "ext": true,
                "k": "aWF6-32KGYaC3A_FEUCk1Bt0JA37zP0wrStgmdCaW-0",
                "key_ops": ["encrypt", "decrypt"],
                "kty": "oct",
            },
        });
        let encrypted = source_of(&json!({ "file": file, "body": "x" })).unwrap();
        assert_eq!(encrypted.uri(), "mxc://x/b");
        assert!(encrypted.is_encrypted() && encrypted.to_sdk().is_ok());
        assert!(source_of(&json!({ "body": "x" })).is_none());
    }
}
