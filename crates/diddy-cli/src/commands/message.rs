//! Messages.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use diddy_core::automation::{Posting, PostingFile};
use diddy_core::{MessageSearchQuery, Outgoing, RoomSummary, SearchHit, TextKind};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{OneMessage, room, yes};
use crate::command::Context;
use crate::failure::{Code, Failure, Outcome};

/// What fits into an answer. Larger files go to the disk.
const MAX_CONTENT: usize = 20 * 1024 * 1024;

/// Marks the token of a search on this device, which the homeserver could make nothing of.
const LOCAL: &str = "local:";

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct List {
    /// The room: its ID, address or exact name, or the Matrix ID of the other person in a direct chat
    pub room: String,
    /// How far to look back in this page: 1 to 200 events (default 20). Edits and reactions count, but are shown with their message
    pub limit: Option<usize>,
    /// `next` of the page before, of the same room and thread
    pub before: Option<String>,
    /// The ID of the first message of a thread: only that thread
    pub thread: Option<String>,
}

pub async fn list(context: Context, input: List) -> Outcome {
    let (core, id) = context.room(&input.room).await?;
    let limit = input.limit.unwrap_or(20);
    let page = match input.thread {
        Some(root) => core.posts_in_thread(id, root, input.before, limit).await?,
        None => core.posts(id, input.before, limit).await?,
    };
    room::page(page)
}

pub async fn get(context: Context, input: OneMessage) -> Outcome {
    let (core, room) = context.room(&input.room).await?;
    let post = core.post(room, input.message).await?;
    serde_json::to_value(post).map_err(|err| Failure::from(anyhow::Error::new(err)))
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Search {
    /// The words to look for
    pub text: String,
    /// Only in this room
    pub room: Option<String>,
    /// `next` of the page before
    pub from: Option<String>,
}

pub async fn search(context: Context, input: Search) -> Outcome {
    let core = context.core().await?;
    let room = input
        .room
        .as_deref()
        .map(|room| crate::command::room_id(&core, room))
        .transpose()?;
    let rooms = core.rooms();
    // The homeserver cannot read it, so it is searched here.
    let encrypted = room
        .clone()
        .filter(|id| rooms.iter().any(|room| room.id == *id && room.is_encrypted));
    let from = search_from(encrypted.is_some(), input.from)?;
    let (hits, next, searched_to_ms, unreadable) = match encrypted {
        Some(room) => {
            let page = core.search_room_history(room, input.text, from).await?;
            let next = page.next.map(|token| format!("{LOCAL}{token}"));
            (page.hits, next, page.searched_to_ms, page.unreadable)
        }
        None => {
            let query = MessageSearchQuery {
                term: input.text,
                rooms: room.into_iter().collect(),
                next_batch: from,
                ..Default::default()
            };
            let found = core.search_messages(query).await?;
            (found.hits, found.next_batch, None, 0)
        }
    };
    let messages: Vec<_> = hits.iter().map(|hit| found(hit, &rooms)).collect();
    let mut answer = json!({ "messages": messages, "next": next });
    if let Some(at) = searched_to_ms {
        answer["searched_to_ms"] = json!(at);
    }
    if unreadable > 0 {
        answer["unreadable"] = json!(unreadable);
    }
    Ok(answer)
}

/// The token to search on from, given where this search looks: on this device in an encrypted
/// room, else on the homeserver. A token of the other kind is a mistake.
fn search_from(encrypted: bool, from: Option<String>) -> Outcome<Option<String>> {
    let Some(from) = from else {
        return Ok(None);
    };
    match (encrypted, from.strip_prefix(LOCAL).map(str::to_owned)) {
        (true, Some(token)) => Ok(Some(token)),
        (false, None) => Ok(Some(from)),
        _ => Err(Failure::invalid(
            "`from` is from another search: pass the `next` of the one before, with the same room, or without one as then.",
        )),
    }
}

/// One message that was found.
fn found(hit: &SearchHit, rooms: &[RoomSummary]) -> Value {
    let mut shown = json!({
        "room_id": hit.room_id,
        "event_id": hit.event_id,
        "sender_id": hit.sender_id,
        "sender_name": hit.sender_name,
        "timestamp_ms": hit.timestamp_ms,
        "text": hit.snippet,
    });
    if let Some(room) = rooms.iter().find(|room| room.id == hit.room_id) {
        shown["room_name"] = json!(room.title());
    }
    if let Some(warning) = hit.trust.filter(|warning| warning.marks_message()) {
        shown["warning"] = json!(warning.reason.text());
    }
    shown
}

#[derive(Clone, Copy, Debug, Default, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Style {
    #[default]
    Text,
    /// For bots: nobody is notified
    Notice,
    /// "Anna waves"
    Emote,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Send {
    /// The room: its ID, address or exact name, or the Matrix ID of the other person in a direct chat
    pub room: String,
    /// The text, in Markdown unless `markdown` is false. `-` on the command line reads it from the standard input
    pub text: String,
    /// `notice` for the output of a bot, `emote` for what somebody does
    #[serde(default)]
    pub style: Style,
    /// Whether the text is Markdown (default) or goes out as it is
    #[serde(default = "yes")]
    pub markdown: bool,
    /// The ID of a message to answer
    pub reply_to: Option<String>,
    /// The ID of the first message of the thread to write in
    pub thread: Option<String>,
    /// Have `@room` in the text notify everybody in the room
    #[serde(default)]
    pub notify_room: bool,
    /// Any text that names this message: sent again with the same key, it arrives only once
    pub key: Option<String>,
}

pub async fn send(context: Context, input: Send) -> Outcome {
    let (core, room) = context.room(&input.room).await?;
    let message = Outgoing {
        body: input.text,
        kind: match input.style {
            Style::Text => TextKind::Text,
            Style::Notice => TextKind::Notice,
            Style::Emote => TextKind::Emote,
        },
        plain: !input.markdown,
        ..Outgoing::default()
    };
    let posting = Posting {
        reply_to: input.reply_to,
        thread: input.thread,
        key: input.key,
    };
    let sent = core.send_post(room.clone(), message, input.notify_room, posting);
    Ok(json!({ "event_id": sent.await?, "room_id": room }))
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SendFile {
    /// The room: its ID, address or exact name, or the Matrix ID of the other person in a direct chat
    pub room: String,
    /// The file on the computer Diddy runs on, with its whole path
    pub path: PathBuf,
    /// Text under the file, in Markdown
    pub caption: Option<String>,
    /// The ID of a message to answer
    pub reply_to: Option<String>,
    /// The ID of the first message of the thread to write in
    pub thread: Option<String>,
    /// Any text that names this message: sent again with the same key, it arrives only once
    pub key: Option<String>,
}

pub async fn send_file(context: Context, input: SendFile) -> Outcome {
    let name = input
        .path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| Failure::invalid("The path names no file."))?
        .to_owned();
    absolute(&input.path)?;
    let (core, room) = context.room(&input.room).await?;
    let size = tokio::fs::metadata(&input.path)
        .await
        .map_err(|err| unreadable(&input.path, &err))?;
    // Asked before reading, so that a huge file is not read for nothing.
    if let Some(max) = core.max_upload_size().await?
        && size.len() > max
    {
        return Err(Failure::invalid(format!(
            "The homeserver takes files of at most {max} bytes; this one has {}.",
            size.len()
        )));
    }
    let bytes = tokio::fs::read(&input.path)
        .await
        .map_err(|err| unreadable(&input.path, &err))?;
    let file = PostingFile {
        name,
        bytes: Arc::new(bytes),
        caption: input.caption,
    };
    let posting = Posting {
        reply_to: input.reply_to,
        thread: input.thread,
        key: input.key,
    };
    let sent = core.send_file_post(room.clone(), file, posting).await?;
    Ok(json!({ "event_id": sent, "room_id": room }))
}

fn unreadable(path: &Path, err: &std::io::Error) -> Failure {
    Failure::invalid(format!("{} cannot be read: {err}", path.display()))
}

/// The process that has the profile runs in another folder than whoever asks. The command line
/// makes paths whole before it sends them.
fn absolute(path: &Path) -> Outcome<()> {
    if path.is_absolute() {
        Ok(())
    } else {
        Err(Failure::invalid("Give the whole path of the file."))
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SendContent {
    /// The room: its ID, address or exact name, or the Matrix ID of the other person in a direct chat
    pub room: String,
    /// The name of the file, whose ending says what it is
    pub name: String,
    /// The content in Base64
    pub base64: String,
    /// Text under the file, in Markdown
    pub caption: Option<String>,
    /// The ID of a message to answer
    pub reply_to: Option<String>,
    /// The ID of the first message of the thread to write in
    pub thread: Option<String>,
    /// Any text that names this message: sent again with the same key, it arrives only once
    pub key: Option<String>,
}

pub async fn send_content(context: Context, input: SendContent) -> Outcome {
    let bytes = STANDARD
        .decode(input.base64.trim())
        .map_err(|err| Failure::invalid(format!("base64: {err}")))?;
    let (core, room) = context.room(&input.room).await?;
    let file = PostingFile {
        // Only the name: others save the file under it.
        name: file_name(&input.name)?,
        bytes: Arc::new(bytes),
        caption: input.caption,
    };
    let posting = Posting {
        reply_to: input.reply_to,
        thread: input.thread,
        key: input.key,
    };
    let sent = core.send_file_post(room.clone(), file, posting).await?;
    Ok(json!({ "event_id": sent, "room_id": room }))
}

/// The last part of a name that may look like a path.
fn file_name(name: &str) -> Outcome<String> {
    let last = name.rsplit(['/', '\\']).next().unwrap_or_default().trim();
    if last.is_empty() || last.trim_matches('.').is_empty() {
        return Err(Failure::invalid("The file needs a name."));
    }
    Ok(last.to_owned())
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SaveFile {
    /// The room: its ID, address or exact name, or the Matrix ID of the other person in a direct chat
    pub room: String,
    /// The ID of the message
    pub message: String,
    /// Where to save it on the computer Diddy runs on: a new file, or a folder. Nothing is overwritten
    pub path: PathBuf,
}

pub async fn save_file(context: Context, input: SaveFile) -> Outcome {
    absolute(&input.path)?;
    let (core, room) = context.room(&input.room).await?;
    let (name, bytes) = core.post_file(room, input.message).await?;
    let path = if input.path.is_dir() {
        // The sender chose the name.
        input.path.join(file_name(&name)?)
    } else {
        input.path
    };
    let written = tokio::task::spawn_blocking(move || {
        use std::io::Write as _;
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .map_err(|err| Failure::invalid(format!("{}: {err}", path.display())))?;
        file.write_all(&bytes)?;
        Ok::<_, Failure>(json!({ "path": path, "size": bytes.len() }))
    });
    written
        .await
        .map_err(|err| Failure::from(anyhow::Error::new(err)))?
}

pub async fn content(context: Context, input: OneMessage) -> Outcome {
    let (core, room) = context.room(&input.room).await?;
    let (name, bytes) = core.post_file(room, input.message).await?;
    if bytes.len() > MAX_CONTENT {
        return Err(Failure::new(
            Code::InvalidInput,
            format!("{name} has {} bytes. Use message.save-file.", bytes.len()),
        ));
    }
    Ok(json!({ "name": name, "size": bytes.len(), "base64": STANDARD.encode(&*bytes) }))
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Edit {
    /// The room: its ID, address or exact name, or the Matrix ID of the other person in a direct chat
    pub room: String,
    /// The ID of the own message
    pub message: String,
    /// The new text, in Markdown
    pub text: String,
}

pub async fn edit(context: Context, input: Edit) -> Outcome {
    let (core, room) = context.room(&input.room).await?;
    let edited = core
        .edit_post(room, input.message, input.text.into())
        .await?;
    Ok(json!({ "event_id": edited }))
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct React {
    /// The room: its ID, address or exact name, or the Matrix ID of the other person in a direct chat
    pub room: String,
    /// The ID of the message
    pub message: String,
    /// The emoji
    pub emoji: String,
    /// Take the own reaction back instead
    #[serde(default)]
    pub remove: bool,
}

pub async fn react(context: Context, input: React) -> Outcome {
    let (core, room) = context.room(&input.room).await?;
    if input.remove {
        let removed = core
            .take_back_reaction(room, input.message, input.emoji)
            .await?;
        return Ok(json!({ "removed": removed }));
    }
    let sent = core.react_to_post(room, input.message, input.emoji).await?;
    Ok(json!({ "event_id": sent }))
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Pin {
    /// The room: its ID, address or exact name
    pub room: String,
    /// The ID of the message
    pub message: String,
    /// Unpin it instead
    #[serde(default)]
    pub remove: bool,
}

pub async fn pin(context: Context, input: Pin) -> Outcome {
    let (core, room) = context.room(&input.room).await?;
    core.set_pinned(room, input.message, !input.remove).await?;
    Ok(json!({}))
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Delete {
    /// The room: its ID, address or exact name, or the Matrix ID of the other person in a direct chat
    pub room: String,
    /// The ID of the message
    pub message: String,
    /// Why, for everybody in the room to read
    pub reason: Option<String>,
}

pub async fn delete(context: Context, input: Delete) -> Outcome {
    let (core, room) = context.room(&input.room).await?;
    let deleted = core.delete_post(room, input.message, input.reason).await?;
    Ok(json!({ "event_id": deleted }))
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Typing {
    /// The room: its ID, address or exact name, or the Matrix ID of the other person in a direct chat
    pub room: String,
    /// Stop it
    #[serde(default)]
    pub stop: bool,
}

pub async fn typing(context: Context, input: Typing) -> Outcome {
    let (core, room) = context.room(&input.room).await?;
    core.set_typing(room, !input.stop).await?;
    Ok(json!({}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_search_goes_on_only_where_it_looked() {
        let from = |encrypted, token: &str| search_from(encrypted, Some(token.to_owned()));
        assert_eq!(from(true, "local:t1").unwrap().as_deref(), Some("t1"));
        assert_eq!(from(false, "s1").unwrap().as_deref(), Some("s1"));
        for (encrypted, token) in [(true, "s1"), (false, "local:t1")] {
            let refused = from(encrypted, token).unwrap_err();
            assert_eq!(refused.code, Code::InvalidInput, "{token}");
        }
        assert_eq!(search_from(true, None).unwrap(), None);
        assert_eq!(search_from(false, None).unwrap(), None);
    }

    #[test]
    fn a_file_name_leads_nowhere_else() {
        let name = |name: &str| file_name(name).ok();
        assert_eq!(name("report.pdf").as_deref(), Some("report.pdf"));
        assert_eq!(name("../../.ssh/config").as_deref(), Some("config"));
        assert_eq!(name("C:\\x\\y.txt").as_deref(), Some("y.txt"));
        for bad in ["", "..", "a/", "a/.."] {
            assert_eq!(name(bad), None, "{bad}");
        }
    }
}
