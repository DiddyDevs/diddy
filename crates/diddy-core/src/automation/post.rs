//! A message as plain data, read from the JSON of its event.

use std::collections::{BTreeMap, HashMap};

use serde::Serialize;
use serde_json::Value;

use crate::message_actions::strip_reply_fallback;
use crate::visible_text;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PostKind {
    Text,
    /// What bots send; clients do not notify for it.
    Notice,
    /// `/me`
    Emote,
    Image,
    Video,
    Audio,
    File,
    Sticker,
    Location,
    Poll,
    /// A reaction to `target`; the text is the emoji.
    Reaction,
    /// The new text of the message `target`.
    Edit,
    /// `target` was deleted.
    Deletion,
    /// The message itself is deleted.
    Deleted,
    /// It cannot be decrypted (yet).
    Unreadable,
    Other,
}

/// The file of a message; its ID is what `Core::post_file` downloads by.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PostFile {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mimetype: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Post {
    pub event_id: String,
    pub room_id: String,
    pub kind: PostKind,
    pub sender_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sender_name: Option<String>,
    /// Milliseconds since the epoch.
    pub timestamp_ms: u64,
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<PostFile>,
    /// The message this one answers.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<String>,
    /// The first message of the thread it is in.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thread: Option<String>,
    /// What a reaction, an edit or a deletion is about.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    /// The signed-in user wrote it.
    pub own: bool,
    /// It names the signed-in user or the whole room.
    pub mentions_me: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub edited: bool,
    /// How often each emoji was used, as far as this page of the history knows.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub reactions: BTreeMap<String, u32>,
    /// Why its encryption does not vouch for who sent it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warning: Option<&'static str>,
}

/// The event types of the history a program is shown.
pub(super) const EVENT_TYPES: [&str; 7] = [
    "m.room.message",
    "m.room.encrypted",
    "m.room.redaction",
    "m.reaction",
    "m.sticker",
    "m.poll.start",
    "org.matrix.msc3381.poll.start",
];

fn text_at<'a>(value: &'a Value, path: &str) -> Option<&'a str> {
    value.pointer(path)?.as_str()
}

impl Post {
    /// Reads an event; `None` for one that is no message. `me` is the signed-in user.
    pub(super) fn read(event: &Value, room_id: &str, me: &str) -> Option<Self> {
        let event_id = text_at(event, "/event_id")?.to_owned();
        let sender_id = text_at(event, "/sender")?.to_owned();
        let content = event.get("content")?;
        let mut post = Self {
            event_id,
            room_id: room_id.to_owned(),
            kind: PostKind::Other,
            own: sender_id == me,
            sender_id,
            sender_name: None,
            timestamp_ms: event
                .get("origin_server_ts")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            text: String::new(),
            file: None,
            reply_to: None,
            thread: None,
            target: None,
            mentions_me: names(content, me),
            edited: false,
            reactions: BTreeMap::new(),
            warning: None,
        };
        let kind = text_at(event, "/type")?;
        if !EVENT_TYPES.contains(&kind) {
            return None;
        }
        // A deletion empties the content of what it deletes. A reaction that was taken back is
        // nothing to tell of.
        if event.pointer("/unsigned/redacted_because").is_some() {
            if kind == "m.reaction" {
                return None;
            }
            post.kind = PostKind::Deleted;
            return Some(post);
        }
        match kind {
            "m.room.redaction" => {
                post.kind = PostKind::Deletion;
                // Older rooms have it outside of the content.
                post.target = text_at(content, "/redacts")
                    .or_else(|| text_at(event, "/redacts"))
                    .map(str::to_owned);
                post.text = clean(text_at(content, "/reason").unwrap_or_default());
                post.target.as_ref()?;
            }
            "m.reaction" => {
                post.kind = PostKind::Reaction;
                post.target = Some(text_at(content, "/m.relates_to/event_id")?.to_owned());
                post.text = clean(text_at(content, "/m.relates_to/key")?);
            }
            "m.room.encrypted" => {
                post.kind = PostKind::Unreadable;
                post.relate(content);
            }
            "m.sticker" => {
                post.kind = PostKind::Sticker;
                post.text = clean(text_at(content, "/body").unwrap_or_default());
                post.file = Some(file(content));
                post.relate(content);
            }
            "m.room.message" => {
                post.relate(content);
                match content.get("m.new_content") {
                    Some(new) if post.target.is_some() => {
                        post.fill(new);
                        post.kind = PostKind::Edit;
                        post.mentions_me = names(content, me);
                    }
                    _ => post.fill(content),
                }
            }
            _ => {
                post.kind = PostKind::Poll;
                post.text = clean(&poll_text(content));
                post.relate(content);
            }
        }
        // A server may put the last edit next to the message it changes.
        if let Some(new) = event.pointer("/unsigned/m.relations/m.replace/content/m.new_content")
            && text_at(event, "/unsigned/m.relations/m.replace/sender") == Some(&post.sender_id)
        {
            post.fill(new);
            post.edited = true;
        }
        Some(post)
    }

    /// What a message says, from its content.
    fn fill(&mut self, content: &Value) {
        let body = text_at(content, "/body").unwrap_or_default();
        self.kind = match text_at(content, "/msgtype") {
            Some("m.text") => PostKind::Text,
            Some("m.notice") => PostKind::Notice,
            Some("m.emote") => PostKind::Emote,
            Some("m.image") => PostKind::Image,
            Some("m.video") => PostKind::Video,
            Some("m.audio") => PostKind::Audio,
            Some("m.file") => PostKind::File,
            Some("m.location") => PostKind::Location,
            _ => PostKind::Other,
        };
        let has_file = matches!(
            self.kind,
            PostKind::Image | PostKind::Video | PostKind::Audio | PostKind::File
        );
        if has_file {
            let file = file(content);
            // Without a name of its own the body is the name, not a caption.
            self.text = match text_at(content, "/filename") {
                Some(name) if name != body => clean(body),
                _ => String::new(),
            };
            self.file = Some(file);
        } else {
            let body = if self.reply_to.is_some() {
                strip_reply_fallback(body)
            } else {
                body
            };
            self.text = clean(body);
            self.file = None;
        }
    }

    /// Which message this one belongs to.
    fn relate(&mut self, content: &Value) {
        let Some(relation) = content.get("m.relates_to") else {
            return;
        };
        let target = text_at(relation, "/event_id").map(str::to_owned);
        let answered = text_at(relation, "/m.in_reply_to/event_id").map(str::to_owned);
        match text_at(relation, "/rel_type") {
            Some("m.replace") => self.target = target,
            Some("m.thread") => {
                self.thread = target;
                // Otherwise it is there for clients without threads.
                let fallback = relation.get("is_falling_back").and_then(Value::as_bool);
                self.reply_to = answered.filter(|_| fallback != Some(true));
            }
            _ => self.reply_to = answered,
        }
    }
}

/// Text without the invisible characters that hide things in it, lines kept.
fn clean(text: &str) -> String {
    visible_text::clean(text).into_owned()
}

fn names(content: &Value, me: &str) -> bool {
    let named = |user: &Value| user.as_str() == Some(me);
    content
        .pointer("/m.mentions/user_ids")
        .and_then(Value::as_array)
        .is_some_and(|users| users.iter().any(named))
        || content.pointer("/m.mentions/room") == Some(&Value::Bool(true))
}

fn file(content: &Value) -> PostFile {
    let name = text_at(content, "/filename").or_else(|| text_at(content, "/body"));
    PostFile {
        name: clean(name.unwrap_or_default()),
        mimetype: text_at(content, "/info/mimetype").map(str::to_owned),
        size: content.pointer("/info/size").and_then(Value::as_u64),
    }
}

/// The question and its numbered answers, whichever way the poll is written.
fn poll_text(content: &Value) -> String {
    fn words(value: &Value) -> Option<&str> {
        text_at(value, "/m.text/0/body")
            .or_else(|| text_at(value, "/org.matrix.msc1767.text"))
            .or_else(|| text_at(value, "/body"))
    }
    let Some(poll) = content
        .get("m.poll")
        .or_else(|| content.get("org.matrix.msc3381.poll.start"))
    else {
        return String::new();
    };
    let question = poll.get("question").and_then(words).unwrap_or_default();
    let mut text = question.to_owned();
    let answers = poll.get("answers").and_then(Value::as_array);
    for (index, answer) in answers.into_iter().flatten().enumerate() {
        text.push_str(&format!(
            "\n{}. {}",
            index + 1,
            words(answer).unwrap_or_default()
        ));
    }
    text
}

/// One page of the history as it reads now: edits and reactions are put into the messages they are
/// about, and leave the list with the deletions. `posts` has the oldest first; so has the result.
pub(super) fn settle(posts: Vec<Post>) -> Vec<Post> {
    let mut edits: HashMap<(String, String), Post> = HashMap::new();
    let mut reactions: HashMap<String, BTreeMap<String, u32>> = HashMap::new();
    let mut settled = Vec::with_capacity(posts.len());
    for post in posts {
        match (post.kind, post.target.clone()) {
            // Later ones replace earlier ones. Only the sender may change a message.
            (PostKind::Edit, Some(target)) => {
                edits.insert((target, post.sender_id.clone()), post);
            }
            (PostKind::Reaction, Some(target)) => {
                let count = reactions
                    .entry(target)
                    .or_default()
                    .entry(post.text)
                    .or_default();
                *count += 1;
            }
            (PostKind::Deletion | PostKind::Edit | PostKind::Reaction, _) => {}
            _ => settled.push(post),
        }
    }
    for post in &mut settled {
        if let Some(edit) = edits.remove(&(post.event_id.clone(), post.sender_id.clone()))
            && !matches!(post.kind, PostKind::Deleted | PostKind::Unreadable)
        {
            post.text = edit.text;
            post.edited = true;
        }
        if let Some(reactions) = reactions.remove(&post.event_id) {
            post.reactions = reactions;
        }
    }
    settled
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const ME: &str = "@me:x";

    fn event(id: &str, kind: &str, content: Value) -> Value {
        json!({
            "event_id": id,
            "sender": "@anna:x",
            "type": kind,
            "origin_server_ts": 7,
            "content": content,
        })
    }

    fn read(event: &Value) -> Post {
        Post::read(event, "!r:x", ME).unwrap()
    }

    fn text(id: &str, body: &str) -> Value {
        event(
            id,
            "m.room.message",
            json!({ "msgtype": "m.text", "body": body }),
        )
    }

    fn edit(id: &str, of: &str, body: &str) -> Value {
        event(
            id,
            "m.room.message",
            json!({
                "msgtype": "m.text",
                "body": format!("* {body}"),
                "m.new_content": { "msgtype": "m.text", "body": body },
                "m.relates_to": { "rel_type": "m.replace", "event_id": of },
            }),
        )
    }

    #[test]
    fn a_message_says_who_wrote_what() {
        let post = read(&text("$1", "Hello"));
        assert_eq!(post.kind, PostKind::Text);
        assert_eq!((post.text.as_str(), post.timestamp_ms), ("Hello", 7));
        assert_eq!(post.sender_id, "@anna:x");
        assert!(!post.own && !post.mentions_me);
        let json = serde_json::to_value(&post).unwrap();
        assert!(json.get("reactions").is_none() && json.get("reply_to").is_none());
    }

    #[test]
    fn an_answer_goes_without_the_quote_of_older_clients() {
        let post = read(&event(
            "$2",
            "m.room.message",
            json!({
                "msgtype": "m.text",
                "body": "> <@me:x> Lunch?\n\nYes",
                "m.mentions": { "user_ids": [ME] },
                "m.relates_to": { "m.in_reply_to": { "event_id": "$1" } },
            }),
        ));
        assert_eq!(post.text, "Yes");
        assert_eq!(post.reply_to.as_deref(), Some("$1"));
        assert!(post.mentions_me);
    }

    #[test]
    fn a_thread_message_answers_only_if_it_says_so() {
        let in_thread = |fallback: bool| {
            read(&event(
                "$3",
                "m.room.message",
                json!({
                    "msgtype": "m.text",
                    "body": "x",
                    "m.relates_to": {
                        "rel_type": "m.thread",
                        "event_id": "$1",
                        "is_falling_back": fallback,
                        "m.in_reply_to": { "event_id": "$2" },
                    },
                }),
            ))
        };
        assert_eq!(in_thread(true).thread.as_deref(), Some("$1"));
        assert_eq!(in_thread(true).reply_to, None);
        assert_eq!(in_thread(false).reply_to.as_deref(), Some("$2"));
    }

    #[test]
    fn a_file_has_a_caption_only_next_to_a_name() {
        let picture = |content: Value| read(&event("$4", "m.room.message", content));
        let plain = picture(json!({
            "msgtype": "m.image", "body": "cat.png", "info": { "mimetype": "image/png", "size": 9 },
        }));
        assert_eq!(plain.text, "");
        let file = plain.file.unwrap();
        assert_eq!((file.name.as_str(), file.size), ("cat.png", Some(9)));
        let captioned = picture(json!({
            "msgtype": "m.image", "filename": "cat.png", "body": "My cat",
        }));
        assert_eq!(captioned.text, "My cat");
        assert_eq!(captioned.file.unwrap().name, "cat.png");
    }

    #[test]
    fn polls_of_both_kinds_read_the_same() {
        let stable = read(&event(
            "$5",
            "m.poll.start",
            json!({ "m.poll": {
                "question": { "m.text": [{ "body": "Lunch?" }] },
                "answers": [{ "m.text": [{ "body": "Yes" }] }, { "m.text": [{ "body": "No" }] }],
            } }),
        ));
        let unstable = read(&event(
            "$6",
            "org.matrix.msc3381.poll.start",
            json!({ "org.matrix.msc3381.poll.start": {
                "question": { "org.matrix.msc1767.text": "Lunch?" },
                "answers": [
                    { "org.matrix.msc1767.text": "Yes" },
                    { "org.matrix.msc1767.text": "No" },
                ],
            } }),
        ));
        assert_eq!(stable.text, "Lunch?\n1. Yes\n2. No");
        assert_eq!(unstable.text, stable.text);
    }

    #[test]
    fn a_page_shows_messages_as_they_are_now() {
        let mut forged = edit("$e2", "$1", "forged");
        forged["sender"] = json!("@eve:x");
        let react = |id: &str| {
            event(
                id,
                "m.reaction",
                json!({ "m.relates_to": { "rel_type": "m.annotation", "event_id": "$1", "key": "👍" } }),
            )
        };
        let events = [
            text("$1", "Helo"),
            edit("$e1", "$1", "Hello"),
            forged,
            react("$r1"),
            react("$r2"),
            text("$2", "Bye"),
        ];
        let page = settle(events.iter().map(read).collect());
        assert_eq!(page.len(), 2);
        assert_eq!((page[0].text.as_str(), page[0].edited), ("Hello", true));
        assert_eq!(page[0].reactions["👍"], 2);
        assert_eq!((page[1].text.as_str(), page[1].edited), ("Bye", false));
    }

    #[test]
    fn an_edit_the_server_adds_counts_only_from_the_sender() {
        let with_edit = |sender: &str| {
            let mut message = text("$1", "Helo");
            let mut replacement = edit("$e", "$1", "Hello");
            replacement["sender"] = json!(sender);
            message["unsigned"] = json!({ "m.relations": { "m.replace": replacement } });
            read(&message).text
        };
        assert_eq!(with_edit("@anna:x"), "Hello");
        assert_eq!(with_edit("@eve:x"), "Helo");
    }

    #[test]
    fn deletions_say_what_is_gone() {
        let new = read(&event(
            "$7",
            "m.room.redaction",
            json!({ "redacts": "$1", "reason": "spam" }),
        ));
        assert_eq!(
            (new.target.as_deref(), new.text.as_str()),
            (Some("$1"), "spam")
        );
        let mut old = event("$8", "m.room.redaction", json!({}));
        old["redacts"] = json!("$1");
        assert_eq!(read(&old).target.as_deref(), Some("$1"));
        let mut deleted = event("$1", "m.room.message", json!({}));
        deleted["unsigned"] = json!({ "redacted_because": {} });
        assert_eq!(read(&deleted).kind, PostKind::Deleted);
    }

    #[test]
    fn what_is_no_message_is_left_out() {
        let topic = event("$9", "m.room.topic", json!({ "topic": "x" }));
        assert_eq!(Post::read(&topic, "!r:x", ME), None);
    }
}
