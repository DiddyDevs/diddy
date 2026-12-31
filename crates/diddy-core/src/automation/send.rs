//! Sending with an answer: the ID of the event the server has, or why it did not take it.

use std::sync::Arc;

use anyhow::{Context as _, Result, bail};
use matrix_sdk::Room;
use matrix_sdk::room::edit::EditedContent;
use matrix_sdk::room::{IncludeRelations, RelationsOptions};
use matrix_sdk::ruma::events::AnyMessageLikeEventContent;
use matrix_sdk::ruma::events::reaction::ReactionEventContent;
use matrix_sdk::ruma::events::relation::{Annotation, RelationType, Thread};
use matrix_sdk::ruma::events::room::message::Relation;
use matrix_sdk::ruma::{EventId, OwnedEventId, OwnedTransactionId, TransactionId, UInt};
use serde_json::Value;

use crate::media_message::{AttachmentRequest, prepare_post};
use crate::outgoing::{Mention, Outgoing, ROOM_MENTION, text_content};
use crate::polls::{PollDraft, start_event, vote_event};
use crate::reply_relation::text_answer;
use crate::service::{Core, CoreFuture, message_actions::look_up};

/// Where a message goes, and how it is told from others.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Posting {
    /// The message it answers.
    pub reply_to: Option<String>,
    /// The first message of the thread it goes to.
    pub thread: Option<String>,
    /// The same key for the same message: sent again, the server takes it only once.
    pub key: Option<String>,
}

/// A file with its text.
#[derive(Clone, Debug)]
pub struct PostingFile {
    pub name: String,
    pub bytes: Arc<Vec<u8>>,
    pub caption: Option<String>,
}

/// The transaction the server knows a message by.
fn transaction(key: Option<&str>) -> OwnedTransactionId {
    match key {
        Some(key) => {
            use sha2::{Digest as _, Sha256};
            // Any text may be a key, but not any text may stand in a URL.
            let digest = hex::encode(Sha256::digest(key.as_bytes()));
            OwnedTransactionId::from(format!("diddy-{digest}"))
        }
        None => TransactionId::new(),
    }
}

/// The people named by their whole ID in `text`, and the room by `@room`: programs know IDs, not
/// how somebody is called.
fn mentions_in(text: &str, room: bool) -> Vec<Mention> {
    let ends = |c: char| c.is_whitespace() || matches!(c, ',' | ';' | '(' | ')' | '<' | '>' | '"');
    let mut found: Vec<Mention> = Vec::new();
    for word in text.split(ends) {
        let word = word.trim_end_matches(['.', ':', '!', '?', '\'', '*']);
        let is_user = word.starts_with('@') && matrix_sdk::ruma::UserId::parse(word).is_ok();
        if (is_user || room && word == ROOM_MENTION) && found.iter().all(|m| m.label != word) {
            found.push(Mention {
                label: word.to_owned(),
                target: word.to_owned(),
            });
        }
    }
    found
}

impl Core {
    /// Sends a text and waits for the server: resolves to the ID of the message. `notify_room`
    /// has an `@room` in it notify everybody.
    pub fn send_post(
        &self,
        room_id: String,
        mut message: Outgoing,
        notify_room: bool,
        posting: Posting,
    ) -> CoreFuture<String> {
        let core = self.clone();
        self.run(async move {
            if message.body.trim().is_empty() {
                bail!("the message is empty");
            }
            let room = core.room_of(&room_id).await?;
            message
                .mentions
                .extend(mentions_in(&message.body, notify_room));
            core.link_rooms(&mut message.mentions).await;
            let content = match (&posting.reply_to, &posting.thread) {
                (Some(answered), thread) => {
                    let answered = look_up(&room, &EventId::parse(answered)?).await?;
                    let content = text_content(message).into();
                    text_answer(
                        content,
                        answered.raw(),
                        room.own_user_id(),
                        thread.is_some(),
                    )?
                }
                (None, Some(root)) => {
                    let root = EventId::parse(root)?;
                    let last = last_in_thread(&room, &root).await;
                    let mut content = text_content(message);
                    content.relates_to = Some(Relation::Thread(Thread::plain(root, last)));
                    content
                }
                (None, None) => text_content(message),
            };
            core.post_event(&room, content.into(), posting.key.as_deref())
                .await
        })
    }

    /// Replaces the text of one of the user's own messages.
    pub fn edit_post(
        &self,
        room_id: String,
        event_id: String,
        mut message: Outgoing,
    ) -> CoreFuture<String> {
        let core = self.clone();
        self.run(async move {
            let room = core.room_of(&room_id).await?;
            message.mentions.extend(mentions_in(&message.body, false));
            core.link_rooms(&mut message.mentions).await;
            let new = EditedContent::RoomMessage(text_content(message).into());
            let content = room
                .make_edit_event(&EventId::parse(&event_id)?, new)
                .await?;
            core.post_event(&room, content, None).await
        })
    }

    /// Reacts to a message with an emoji. The server refuses the same reaction a second time.
    pub fn react_to_post(
        &self,
        room_id: String,
        event_id: String,
        emoji: String,
    ) -> CoreFuture<String> {
        let core = self.clone();
        self.run(async move {
            let room = core.room_of(&room_id).await?;
            let to = Annotation::new(EventId::parse(&event_id)?, emoji);
            core.post_event(&room, ReactionEventContent::new(to).into(), None)
                .await
        })
    }

    /// Takes back the user's own reactions with this emoji; resolves to how many there were.
    pub fn take_back_reaction(
        &self,
        room_id: String,
        event_id: String,
        emoji: String,
    ) -> CoreFuture<usize> {
        let core = self.clone();
        self.run(async move {
            let room = core.room_of(&room_id).await?;
            let mut from = None;
            let mut own = Vec::new();
            loop {
                let options = RelationsOptions {
                    from: from.take(),
                    include_relations: IncludeRelations::RelationsOfType(RelationType::Annotation),
                    limit: Some(UInt::from(100_u32)),
                    ..Default::default()
                };
                let page = room.relations(EventId::parse(&event_id)?, options).await?;
                for event in &page.chunk {
                    let json: Value = event.raw().deserialize_as_unchecked()?;
                    let key = json.pointer("/content/m.relates_to/key");
                    let sender = json.get("sender").and_then(Value::as_str);
                    if key.and_then(Value::as_str) == Some(emoji.as_str())
                        && sender == Some(room.own_user_id().as_str())
                        && let Some(id) = event.event_id()
                    {
                        own.push(id.to_owned());
                    }
                }
                let Some(next) = page.next_batch_token else {
                    break;
                };
                from = Some(next);
            }
            for id in &own {
                room.redact(id, None, None).await?;
            }
            Ok(own.len())
        })
    }

    /// Deletes a message for everybody.
    pub fn delete_post(
        &self,
        room_id: String,
        event_id: String,
        reason: Option<String>,
    ) -> CoreFuture<String> {
        let core = self.clone();
        self.run(async move {
            let room = core.room_of(&room_id).await?;
            let deleted = room
                .redact(&EventId::parse(&event_id)?, reason.as_deref(), None)
                .await?;
            Ok(deleted.event_id.to_string())
        })
    }

    /// Uploads a file and sends it.
    pub fn send_file_post(
        &self,
        room_id: String,
        file: PostingFile,
        posting: Posting,
    ) -> CoreFuture<String> {
        let core = self.clone();
        self.run(async move {
            let room = core.room_of(&room_id).await?;
            let mentions = mentions_in(file.caption.as_deref().unwrap_or_default(), false);
            let request = AttachmentRequest {
                source: crate::AttachmentSource::Bytes {
                    filename: file.name,
                    bytes: file.bytes,
                },
                caption: file.caption,
                plain: false,
                in_reply_to: posting.reply_to,
                mentions,
                spoiler: false,
            };
            let max = core.max_upload_size().await.ok().flatten();
            let (name, mime, bytes, config) = prepare_post(
                &core,
                &room,
                request,
                posting.thread.as_deref(),
                transaction(posting.key.as_deref()),
                max,
            )
            .await?;
            let sent = room.send_attachment(name, &mime, bytes, config).await?;
            Ok(sent.event_id.to_string())
        })
    }

    /// Sends a poll.
    pub fn send_poll_post(&self, room_id: String, draft: PollDraft) -> CoreFuture<String> {
        let core = self.clone();
        self.run(async move {
            let room = core.room_of(&room_id).await?;
            core.post_event(&room, start_event(&draft)?, None).await
        })
    }

    /// Votes for the answers with these numbers, the first one being 1; none withdraws the vote.
    pub fn vote_post(
        &self,
        room_id: String,
        event_id: String,
        answers: Vec<usize>,
    ) -> CoreFuture<String> {
        let core = self.clone();
        self.run(async move {
            let room = core.room_of(&room_id).await?;
            let event_id = EventId::parse(&event_id)?;
            let poll = look_up(&room, &event_id).await?;
            let poll: Value = poll.raw().deserialize_as_unchecked()?;
            let (ids, stable) = answer_ids(&poll).context("this message is not a poll")?;
            let chosen = answers
                .iter()
                .map(|number| {
                    let index = number.checked_sub(1);
                    let id = index.and_then(|index| ids.get(index));
                    id.cloned()
                        .with_context(|| format!("the poll has no answer {number}"))
                })
                .collect::<Result<Vec<_>>>()?;
            core.post_event(&room, vote_event(event_id, chosen, stable), None)
                .await
        })
    }

    async fn post_event(
        &self,
        room: &Room,
        content: AnyMessageLikeEventContent,
        key: Option<&str>,
    ) -> Result<String> {
        let sent = room
            .send(content)
            .with_transaction_id(transaction(key))
            .await?;
        Ok(sent.response.event_id.to_string())
    }
}

/// The IDs of a poll's answers in their order, and whether it is of the stable kind.
fn answer_ids(event: &Value) -> Option<(Vec<String>, bool)> {
    let content = event.get("content")?;
    let (poll, key, stable) = match content.get("m.poll") {
        Some(poll) => (poll, "m.id", true),
        None => (content.get("org.matrix.msc3381.poll.start")?, "id", false),
    };
    let answers = poll.get("answers")?.as_array()?;
    let id = |answer: &Value| Some(answer.get(key)?.as_str()?.to_owned());
    Some((answers.iter().map(id).collect::<Option<_>>()?, stable))
}

/// The last message of a thread, which clients without threads show as answered.
pub(crate) async fn last_in_thread(room: &Room, root: &EventId) -> OwnedEventId {
    let options = RelationsOptions {
        include_relations: IncludeRelations::RelationsOfType(RelationType::Thread),
        limit: Some(UInt::from(1_u32)),
        ..Default::default()
    };
    let last = room.relations(root.to_owned(), options).await.ok();
    last.and_then(|page| Some(page.chunk.first()?.event_id()?.to_owned()))
        .unwrap_or_else(|| root.to_owned())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn the_same_key_is_the_same_message() {
        assert_eq!(transaction(Some("a/b ?")), transaction(Some("a/b ?")));
        assert_ne!(transaction(Some("a")), transaction(Some("b")));
        assert_ne!(transaction(None), transaction(None));
        let id = transaction(Some("a/b ?")).to_string();
        assert!(id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'));
    }

    #[test]
    fn people_are_named_by_their_id() {
        let named = |text: &str, room| {
            let mentions = mentions_in(text, room);
            mentions.into_iter().map(|m| m.target).collect::<Vec<_>>()
        };
        assert_eq!(
            named(
                "Hi @anna:example.org, and (@bob:x.org)! @anna:example.org.",
                false
            ),
            ["@anna:example.org", "@bob:x.org"]
        );
        assert!(named("mail me@example.org or @anna", false).is_empty());
        assert!(named("@room look", false).is_empty());
        assert_eq!(named("@room look", true), ["@room"]);
    }

    #[test]
    fn answers_have_an_id_in_both_kinds_of_poll() {
        let stable = json!({ "content": { "m.poll": { "answers": [{ "m.id": "a" }] } } });
        assert_eq!(answer_ids(&stable), Some((vec!["a".to_owned()], true)));
        let unstable = json!({ "content": {
            "org.matrix.msc3381.poll.start": { "answers": [{ "id": "b" }] },
        } });
        assert_eq!(answer_ids(&unstable), Some((vec!["b".to_owned()], false)));
        assert_eq!(answer_ids(&json!({ "content": { "body": "x" } })), None);
    }
}
