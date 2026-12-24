use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use diddy_core::private_file::{self, Stored};
use gpui::prelude::*;
use gpui::{Context, KeyDownEvent, Window};
use serde::{Deserialize, Serialize};

use super::Workspace;
use crate::message_model::ComposerMode;

/// The most rooms that keep a draft; the oldest are forgotten beyond that.
const MAX_DRAFTS: usize = 200;

/// The message being answered when the draft was left.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct DraftReply {
    pub event_id: String,
    pub sender: String,
    pub sender_id: String,
    pub snippet: String,
}

/// What a room's composer held: text, the people and rooms chosen from the
/// autocomplete menu (label and target), and the reply being written.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Draft {
    pub text: String,
    #[serde(default)]
    pub mentions: Vec<(String, String)>,
    #[serde(default)]
    pub reply: Option<DraftReply>,
}

impl Draft {
    /// A draft with nothing worth keeping: no text and no reply.
    fn is_empty(&self) -> bool {
        self.text.trim().is_empty() && self.reply.is_none()
    }
}

/// Drafts by room ID, in the order they were last changed.
#[derive(Debug, Default)]
pub(super) struct Drafts {
    map: BTreeMap<String, (u64, Draft)>,
    clock: u64,
    /// Changed since the last write.
    dirty: bool,
    /// The file holds drafts that could not be read: it is not written.
    blocked: bool,
}

#[derive(Serialize, Deserialize)]
struct File {
    drafts: BTreeMap<String, Draft>,
}

impl Drafts {
    pub fn get(&self, room_id: &str) -> Option<&Draft> {
        self.map.get(room_id).map(|(_, draft)| draft)
    }

    /// Keeps `draft` for the room, or forgets the room's draft if it is
    /// empty. Returns whether anything changed.
    pub fn set(&mut self, room_id: &str, draft: Draft) -> bool {
        if draft.is_empty() {
            let removed = self.map.remove(room_id).is_some();
            self.dirty |= removed;
            return removed;
        }
        if self.get(room_id) == Some(&draft) {
            return false;
        }
        self.clock += 1;
        self.map.insert(room_id.to_owned(), (self.clock, draft));
        self.dirty = true;
        self.trim();
        true
    }

    fn trim(&mut self) {
        while self.map.len() > MAX_DRAFTS {
            let oldest = self
                .map
                .iter()
                .min_by_key(|(_, (age, _))| *age)
                .map(|(room, _)| room.clone());
            match oldest {
                Some(room) => self.map.remove(&room),
                None => break,
            };
        }
    }

    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    /// The write of [`Self::take_json`] did not reach the disk: the next
    /// chance writes again.
    pub fn write_failed(&mut self) {
        self.dirty = true;
    }

    /// The file content, and marks the drafts as written. `None` when the
    /// file must be left as it is.
    pub fn take_json(&mut self) -> Option<String> {
        if self.blocked {
            return None;
        }
        self.dirty = false;
        let mut ordered: Vec<_> = self.map.iter().collect();
        ordered.sort_by_key(|(_, (age, _))| *age);
        let file = File {
            drafts: ordered
                .into_iter()
                .map(|(room, (_, draft))| (room.clone(), draft.clone()))
                .collect(),
        };
        serde_json::to_string(&file).ok()
    }

    fn from_file(file: File) -> Self {
        let mut drafts = Self::default();
        for (room, draft) in file.drafts {
            drafts.set(&room, draft);
        }
        drafts.dirty = false;
        drafts
    }

    /// Reads the drafts at `path`. A damaged file is kept as a copy before the
    /// next draft replaces it; one that cannot be read is left alone.
    pub fn load(path: &Path) -> Self {
        match private_file::read_stored(path, |bytes| serde_json::from_slice::<File>(bytes)) {
            Stored::Found(file) => Self::from_file(file),
            Stored::Missing | Stored::Damaged(_) => Self::default(),
            Stored::Blocked => Self {
                blocked: true,
                ..Self::default()
            },
        }
    }
}

/// How long the drafts rest before they are written: typing does not hit the disk.
const WRITE_DELAY: std::time::Duration = std::time::Duration::from_millis(300);

impl Workspace {
    /// Where the drafts of the account on screen are kept.
    fn drafts_path(&self, cx: &Context<Self>) -> PathBuf {
        self.state.read(cx).core().data_dir().join("drafts.json")
    }

    pub(super) fn load_drafts(path: &Path) -> Drafts {
        Drafts::load(path)
    }

    /// Keeps what the composer holds as the draft of the room it belongs to.
    /// Cheap to call often: nothing happens unless the draft changed.
    pub(super) fn sync_draft(&mut self, cx: &mut Context<Self>) {
        // The text of an edit is not a draft.
        if matches!(self.composer_mode(), ComposerMode::Edit { .. }) {
            return;
        }
        let Some(room_id) = self.composer_room().map(str::to_owned) else {
            return;
        };
        let draft = Draft {
            text: self.composer.read(cx).value().to_owned(),
            mentions: self
                .mentions
                .iter()
                .map(|mention| (mention.label.clone(), mention.target.clone()))
                .collect(),
            reply: match self.composer_mode() {
                ComposerMode::Reply {
                    event_id,
                    sender,
                    sender_id,
                    snippet,
                } => Some(DraftReply {
                    event_id: event_id.clone(),
                    sender: sender.clone(),
                    sender_id: sender_id.clone(),
                    snippet: snippet.clone(),
                }),
                _ => None,
            },
        };
        if self.drafts.set(&room_id, draft) {
            self.write_drafts_soon(cx);
        }
    }

    fn write_drafts_soon(&mut self, cx: &mut Context<Self>) {
        self.drafts_generation += 1;
        let generation = self.drafts_generation;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(WRITE_DELAY).await;
            this.update(cx, |this, cx| {
                if this.drafts_generation == generation {
                    this.write_drafts(cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn write_drafts(&mut self, cx: &mut Context<Self>) {
        if !self.drafts.is_dirty() {
            return;
        }
        let Some(json) = self.drafts.take_json() else {
            return;
        };
        let path = self.drafts_path(cx);
        let write = cx.background_spawn(async move { private_file::write(&path, json) });
        cx.spawn(async move |this, cx| {
            if let Err(err) = write.await {
                tracing::warn!("saving the drafts failed: {err}");
                this.update(cx, |this, _| this.drafts.write_failed()).ok();
            }
        })
        .detach();
    }

    /// Puts the draft of `room_id` into the composer, or empties it.
    pub(super) fn restore_draft(
        &mut self,
        room_id: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let draft = room_id
            .and_then(|room_id| self.drafts.get(room_id))
            .cloned()
            .unwrap_or_default();
        self.mentions = draft
            .mentions
            .iter()
            .map(|(label, target)| diddy_core::Mention {
                label: label.clone(),
                target: target.clone(),
            })
            .collect();
        self.set_composer_mode(match draft.reply {
            Some(reply) => ComposerMode::Reply {
                event_id: reply.event_id,
                sender: reply.sender,
                sender_id: reply.sender_id,
                snippet: reply.snippet,
            },
            None => ComposerMode::Send,
        });
        self.composer
            .update(cx, |input, cx| input.set_value(draft.text, window, cx));
    }

    pub(super) fn on_workspace_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let in_field = window
            .context_stack()
            .iter()
            .any(|context| context.contains("TextInput"));
        if in_field || self.overlay_open(cx) || self.state.read(cx).selected_room.is_none() {
            return;
        }
        let keystroke = &event.keystroke;
        let modifiers = keystroke.modifiers;
        if keystroke.key == "escape" {
            self.mark_open_room_read(cx);
            return;
        }
        let paste = keystroke.key == "v" && (modifiers.control || modifiers.platform);
        let text = typed_text(
            keystroke.key_char.as_deref(),
            modifiers.control,
            modifiers.alt,
            modifiers.platform,
        );
        if !paste && text.is_none() {
            return;
        }
        use gpui::Focusable as _;
        self.composer.focus_handle(cx).focus(window, cx);
        self.composer.update(cx, |input, cx| {
            if paste {
                input.paste_clipboard(window, cx);
            } else if let Some(text) = &text {
                input.insert(text, window, cx);
            }
        });
        cx.stop_propagation();
    }

    /// Escape in a room marks it read, unless something else was closed by it.
    pub(super) fn mark_open_room_read(&mut self, cx: &mut Context<Self>) {
        if self.overlay_open(cx) {
            return;
        }
        let Some(room_id) = self.state.read(cx).selected_room.clone() else {
            return;
        };
        let request = self.state.read(cx).core().mark_room_read(room_id);
        crate::spawn_request(cx, async move {
            if let Err(err) = request.await {
                tracing::warn!("marking the room read failed: {err:#}");
            }
        })
        .detach();
    }
}

/// Whether a key press that reached the workspace without a focused field is
/// text to hand to the composer: a printable character without Ctrl, Alt or
/// the platform key (Shift is fine). Returns the text.
pub(super) fn typed_text(
    key_char: Option<&str>,
    control: bool,
    alt: bool,
    platform: bool,
) -> Option<String> {
    if control || alt || platform {
        return None;
    }
    let text = key_char?;
    // Enter, Tab, Escape and other control keys carry no printable text.
    let printable = !text.is_empty() && text.chars().all(|ch| !ch.is_control());
    printable.then(|| text.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draft(text: &str) -> Draft {
        Draft {
            text: text.into(),
            ..Draft::default()
        }
    }

    #[test]
    fn a_draft_is_kept_per_room() {
        let mut drafts = Drafts::default();
        assert!(drafts.set("!a:x", draft("hello")));
        assert!(drafts.set("!b:x", draft("other")));
        assert_eq!(drafts.get("!a:x").map(|d| d.text.as_str()), Some("hello"));
        assert_eq!(drafts.get("!b:x").map(|d| d.text.as_str()), Some("other"));
        assert_eq!(drafts.get("!c:x"), None);
    }

    #[test]
    fn an_empty_text_forgets_the_draft() {
        let mut drafts = Drafts::default();
        drafts.set("!a:x", draft("hello"));
        assert!(drafts.set("!a:x", draft("  \n")));
        assert_eq!(drafts.get("!a:x"), None);
        // Nothing to forget the second time.
        assert!(!drafts.set("!a:x", draft("")));
    }

    #[test]
    fn the_same_draft_is_not_a_change() {
        let mut drafts = Drafts::default();
        drafts.set("!a:x", draft("hello"));
        drafts.take_json();
        assert!(!drafts.is_dirty());
        assert!(!drafts.set("!a:x", draft("hello")));
        assert!(!drafts.is_dirty());
        assert!(drafts.set("!a:x", draft("hello!")));
        assert!(drafts.is_dirty());
    }

    #[test]
    fn a_draft_that_was_not_written_is_written_again() {
        let mut drafts = Drafts::default();
        drafts.set("!a:x", draft("hello"));
        drafts.take_json();
        drafts.write_failed();
        assert!(drafts.is_dirty());
    }

    #[test]
    fn a_file_that_cannot_be_used_is_not_lost() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("drafts.json");

        std::fs::write(&path, "not json").unwrap();
        let mut drafts = Drafts::load(&path);
        assert_eq!(
            std::fs::read_to_string(dir.path().join("drafts.json.unreadable")).unwrap(),
            "not json"
        );
        drafts.set("!a:x", draft("new"));
        assert!(drafts.take_json().is_some());

        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        let mut drafts = Drafts::load(&path);
        drafts.set("!a:x", draft("new"));
        assert_eq!(drafts.take_json(), None);
    }

    #[test]
    fn drafts_survive_a_restart() {
        let mut drafts = Drafts::default();
        drafts.set(
            "!a:x",
            Draft {
                text: "hi @Al".into(),
                mentions: vec![("@Al".into(), "@al:x".into())],
                reply: Some(DraftReply {
                    event_id: "$e".into(),
                    sender: "Al".into(),
                    sender_id: "@al:x".into(),
                    snippet: "hey".into(),
                }),
            },
        );
        let json = drafts.take_json().expect("serialises");
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("drafts.json");
        std::fs::write(&path, json).unwrap();
        let again = Drafts::load(&path);
        assert_eq!(again.get("!a:x"), drafts.get("!a:x"));
        assert!(!again.is_dirty());
    }

    #[test]
    fn the_oldest_drafts_go_first() {
        let mut drafts = Drafts::default();
        for n in 0..MAX_DRAFTS + 3 {
            drafts.set(&format!("!{n}:x"), draft("text"));
        }
        assert_eq!(drafts.map.len(), MAX_DRAFTS);
        assert_eq!(drafts.get("!0:x"), None);
        assert_eq!(drafts.get("!2:x"), None);
        assert!(drafts.get("!3:x").is_some());
    }

    #[test]
    fn printable_keys_go_to_the_composer() {
        assert_eq!(typed_text(Some("a"), false, false, false), Some("a".into()));
        assert_eq!(typed_text(Some("Ä"), false, false, false), Some("Ä".into()));
        assert_eq!(typed_text(Some(" "), false, false, false), Some(" ".into()));
        // Shortcuts, and keys without text.
        assert_eq!(typed_text(Some("a"), true, false, false), None);
        assert_eq!(typed_text(Some("a"), false, true, false), None);
        assert_eq!(typed_text(Some("a"), false, false, true), None);
        assert_eq!(typed_text(None, false, false, false), None);
        assert_eq!(typed_text(Some("\n"), false, false, false), None);
        assert_eq!(typed_text(Some("\u{1b}"), false, false, false), None);
        assert_eq!(typed_text(Some(""), false, false, false), None);
    }
}
