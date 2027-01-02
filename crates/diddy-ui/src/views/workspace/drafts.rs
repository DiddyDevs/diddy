use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};

use diddy_core::private_file::{self, Stored};
use diddy_core::{CoreFuture, PrivateQuote, ScheduledDraft, VoiceClip};
use gpui::prelude::*;
use gpui::{Context, Entity, KeyDownEvent, Keystroke, Window};
use serde::{Deserialize, Serialize};

use super::Workspace;
use crate::components::InputEvent;
use crate::message_model::ComposerMode;
use crate::unsaved_edit_model::UnsavedEdits;
use crate::unsent_model::{self, Place, Unsent};
use crate::views::thread_panel::ThreadPanel;

#[cfg(test)]
mod spec;

/// The most rooms that keep a draft, and the most threads; the oldest are
/// forgotten beyond that.
const MAX_DRAFTS: usize = 200;

/// The message being answered when the draft was left.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct DraftReply {
    pub event_id: String,
    pub sender: String,
    pub sender_id: String,
    pub snippet: String,
    /// Set if the message is in another room, which makes this a private
    /// reply. Missing in files of older versions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub elsewhere: Option<OtherRoom>,
}

/// The room of a message that is quoted in a direct chat.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct OtherRoom {
    pub room_id: String,
    pub via: Vec<String>,
}

impl From<PrivateQuote> for DraftReply {
    fn from(quote: PrivateQuote) -> Self {
        Self {
            event_id: quote.event_id,
            sender: quote.sender,
            sender_id: quote.sender_id,
            snippet: quote.snippet,
            elsewhere: Some(OtherRoom {
                room_id: quote.room_id,
                via: quote.via,
            }),
        }
    }
}

/// What the composer of a room or a thread held: text, the people and rooms chosen from the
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

    /// What is left once `sent` went out: a reply begun since. `None` if the
    /// text or any mention target has changed since.
    fn without(&self, sent: &Draft) -> Option<Draft> {
        (self.text == sent.text && self.mentions == sent.mentions).then(|| Draft {
            reply: self
                .reply
                .clone()
                .filter(|reply| sent.reply.as_ref() != Some(reply)),
            ..Draft::default()
        })
    }

    /// Both drafts, `more` on a line of its own after what is there.
    fn and(mut self, more: Draft) -> Draft {
        self.text = unsent_model::joined(&self.text, &more.text);
        self.mentions.extend(more.mentions);
        self.reply = self.reply.or(more.reply);
        self
    }

    /// The mode the composer is in with this draft.
    fn mode(&self) -> ComposerMode {
        let Some(reply) = self.reply.clone() else {
            return ComposerMode::Send;
        };
        match reply.elsewhere {
            Some(other) => ComposerMode::ReplyPrivately(PrivateQuote {
                room_id: other.room_id,
                event_id: reply.event_id,
                sender_id: reply.sender_id,
                sender: reply.sender,
                snippet: reply.snippet,
                via: other.via,
            }),
            None => ComposerMode::Reply {
                event_id: reply.event_id,
                sender: reply.sender,
                sender_id: reply.sender_id,
                snippet: reply.snippet,
            },
        }
    }
}

impl From<Unsent> for Draft {
    fn from(message: Unsent) -> Self {
        Self {
            text: message.text,
            mentions: message
                .mentions
                .into_iter()
                .map(|mention| (mention.label, mention.target))
                .collect(),
            reply: match message.mode {
                ComposerMode::Reply {
                    event_id,
                    sender,
                    sender_id,
                    snippet,
                } => Some(DraftReply {
                    event_id,
                    sender,
                    sender_id,
                    snippet,
                    elsewhere: None,
                }),
                ComposerMode::ReplyPrivately(quote) => Some(quote.into()),
                ComposerMode::Send | ComposerMode::Edit { .. } => None,
            },
        }
    }
}

/// For the composer it was left in, which takes it like a message that comes
/// back.
impl From<Draft> for Unsent {
    fn from(draft: Draft) -> Self {
        let mode = draft.mode();
        Self {
            text: draft.text,
            mentions: draft
                .mentions
                .into_iter()
                .map(|(label, target)| diddy_core::Mention { label, target })
                .collect(),
            mode,
            ..Self::default()
        }
    }
}

impl From<ScheduledDraft> for Draft {
    fn from(draft: ScheduledDraft) -> Self {
        Self {
            text: draft.text,
            mentions: draft
                .mentions
                .into_iter()
                .map(|mention| (mention.label, mention.target))
                .collect(),
            reply: draft.reply.map(|reply| DraftReply {
                event_id: reply.event_id,
                sender: reply.sender,
                sender_id: reply.sender_id,
                snippet: reply.snippet,
                elsewhere: None,
            }),
        }
    }
}

/// Drafts by room ID, and those of threads, in the order they were last
/// changed.
#[derive(Clone, Debug, Default)]
pub(super) struct Drafts {
    map: BTreeMap<String, (u64, Draft)>,
    /// By room ID and the ID of the thread's first message.
    threads: BTreeMap<(String, String), (u64, Draft)>,
    /// The messages being edited, as they go to the disk. They are no drafts:
    /// the editors have them from [`Workspace::edits`].
    edits: UnsavedEdits,
    clock: u64,
    /// Changed since the last write.
    dirty: bool,
    /// The file holds drafts that could not be read: it is not written.
    blocked: bool,
}

#[derive(Serialize, Deserialize)]
struct File {
    drafts: BTreeMap<String, StoredDraft>,
    /// Missing in files of older versions, which drop it when they write.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    threads: Vec<StoredThreadDraft>,
    /// Likewise.
    #[serde(default, skip_serializing_if = "UnsavedEdits::is_empty")]
    edits: UnsavedEdits,
}

#[derive(Serialize, Deserialize)]
struct StoredThreadDraft {
    room: String,
    root: String,
    #[serde(flatten)]
    draft: StoredDraft,
}

#[derive(Serialize, Deserialize)]
struct StoredDraft {
    // Older files have no age. Ties retain their previous room ID order.
    #[serde(default)]
    age: u64,
    #[serde(flatten)]
    draft: Draft,
}

impl Drafts {
    pub fn get(&self, room_id: &str) -> Option<&Draft> {
        self.map.get(room_id).map(|(_, draft)| draft)
    }

    /// Keeps `draft` for the room, or forgets the room's draft if it is
    /// empty. Returns whether anything changed.
    pub fn set(&mut self, room_id: &str, draft: Draft) -> bool {
        let changed = keep(&mut self.map, &mut self.clock, room_id.to_owned(), draft);
        self.dirty |= changed;
        changed
    }

    /// The draft of the thread that `root` began in `room_id`.
    pub fn thread(&self, room_id: &str, root: &str) -> Option<&Draft> {
        self.threads
            .iter()
            .find(|((room, first), _)| room == room_id && first == root)
            .map(|(_, (_, draft))| draft)
    }

    /// [`Drafts::set`] for a thread.
    pub fn set_thread(&mut self, room_id: &str, root: &str, draft: Draft) -> bool {
        let thread = (room_id.to_owned(), root.to_owned());
        let changed = keep(&mut self.threads, &mut self.clock, thread, draft);
        self.dirty |= changed;
        changed
    }

    /// The messages that were being edited when the drafts were written.
    pub fn edits(&self) -> &UnsavedEdits {
        &self.edits
    }

    /// Has `edits` written with the drafts.
    pub fn set_edits(&mut self, edits: &UnsavedEdits) {
        if self.edits != *edits {
            self.edits = edits.clone();
            self.dirty = true;
        }
    }

    /// `sent` went out from the composer of `room_id`, maybe a while ago:
    /// takes it out of that room's draft, unless the draft says something else
    /// by now. Returns whether it did.
    pub fn sent(&mut self, room_id: &str, sent: &Draft) -> bool {
        match self.get(room_id).and_then(|draft| draft.without(sent)) {
            Some(rest) => self.set(room_id, rest),
            None => false,
        }
    }

    /// Whether a message of `room_id` that could not be sent can be its draft
    /// again. Files (`staged`: there are some by now) only wait in an open
    /// composer.
    pub fn takes(
        &self,
        room_id: &str,
        message: &Unsent,
        mode: Option<&ComposerMode>,
        staged: bool,
    ) -> bool {
        // Edits are deliberately absent from the draft map.
        let editing = matches!(mode, Some(ComposerMode::Edit { .. }));
        let free = self.get(room_id).is_none() && !staged && !editing;
        free && message.voice.is_none() && (mode.is_some() || message.files.is_empty())
    }

    /// Has the draft of `room_id` answer `quote`, instead of what it answered.
    /// What is typed there stays.
    pub fn reply_privately(&mut self, room_id: &str, quote: PrivateQuote) {
        let mut draft = self.get(room_id).cloned().unwrap_or_default();
        draft.reply = Some(quote.into());
        self.set(room_id, draft);
    }

    /// Adds `draft` to what `room_id` has.
    pub fn add(&mut self, room_id: &str, draft: Draft) {
        let draft = self.get(room_id).cloned().unwrap_or_default().and(draft);
        self.set(room_id, draft);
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
        let file = File {
            edits: self.edits.clone(),
            threads: self
                .threads
                .iter()
                .map(|((room, root), (age, draft))| StoredThreadDraft {
                    room: room.clone(),
                    root: root.clone(),
                    draft: StoredDraft {
                        age: *age,
                        draft: draft.clone(),
                    },
                })
                .collect(),
            drafts: self
                .map
                .iter()
                .map(|(room, (age, draft))| {
                    (
                        room.clone(),
                        StoredDraft {
                            age: *age,
                            draft: draft.clone(),
                        },
                    )
                })
                .collect(),
        };
        serde_json::to_string(&file).ok()
    }

    fn from_file(file: File) -> Self {
        let mut drafts = Self::default();
        // Replay changes to rebuild a compact clock even for very large stored ages.
        let mut ordered: Vec<_> = file.drafts.into_iter().collect();
        ordered.sort_by_key(|(_, stored)| stored.age);
        for (room, StoredDraft { draft, .. }) in ordered {
            drafts.set(&room, draft);
        }
        // Only threads are compared with threads for their age.
        let mut threads = file.threads;
        threads.sort_by_key(|thread| thread.draft.age);
        for StoredThreadDraft { room, root, draft } in threads {
            drafts.set_thread(&room, &root, draft.draft);
        }
        drafts.edits = file.edits;
        drafts.edits.limit();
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

/// Puts `draft` at `key`, or forgets what is there if it is empty. The oldest
/// go once there are more than [`MAX_DRAFTS`]. Returns whether anything changed.
fn keep<K: Ord + Clone>(
    map: &mut BTreeMap<K, (u64, Draft)>,
    clock: &mut u64,
    key: K,
    draft: Draft,
) -> bool {
    if draft.is_empty() {
        return map.remove(&key).is_some();
    }
    if map.get(&key).is_some_and(|(_, kept)| *kept == draft) {
        return false;
    }
    *clock += 1;
    map.insert(key, (*clock, draft));
    while map.len() > MAX_DRAFTS {
        let oldest = map
            .iter()
            .min_by_key(|(_, (age, _))| *age)
            .map(|(key, _)| key.clone());
        match oldest {
            Some(key) => map.remove(&key),
            None => break,
        };
    }
    true
}

/// The writes of the drafts, which run in the background and may overtake each other: an older one
/// does not replace what a newer one wrote.
#[derive(Default)]
pub(super) struct Writes {
    begun: u64,
    /// The newest that is done.
    done: Arc<Mutex<u64>>,
}

impl Writes {
    /// The next write, to be run on any thread.
    fn begin(
        &mut self,
    ) -> impl FnOnce(&Path, &str) -> std::io::Result<()> + Send + 'static + use<> {
        self.begun += 1;
        let (number, done) = (self.begun, self.done.clone());
        move |path, json| {
            let mut done = done.lock().unwrap_or_else(PoisonError::into_inner);
            if *done < number {
                private_file::write(path, json)?;
                *done = number;
            }
            Ok(())
        }
    }
}

/// How long the drafts rest before they are written: typing does not hit the disk.
const WRITE_DELAY: std::time::Duration = std::time::Duration::from_millis(300);

impl Workspace {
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
        if self.drafts.set(&room_id, self.composer_draft(cx)) {
            self.write_drafts_soon(cx);
        }
    }

    /// Keeps what the composer of `panel` holds as the draft of its thread.
    pub(super) fn keep_thread_draft(
        &mut self,
        panel: &Entity<ThreadPanel>,
        cx: &mut Context<Self>,
    ) {
        let panel = panel.read(cx);
        let (room, root) = (panel.room_id(), panel.root_event_id());
        if self.drafts.set_thread(room, root, panel.draft(cx).into()) {
            self.write_drafts_soon(cx);
        }
    }

    /// What the composer holds, for its room.
    pub(super) fn composer_draft(&self, cx: &Context<Self>) -> Draft {
        self.written(cx).into()
    }

    /// What the composer holds, to be sent.
    pub(super) fn written(&self, cx: &Context<Self>) -> Unsent {
        Unsent {
            text: self.composer.read(cx).value().to_owned(),
            mentions: self.mentions.clone(),
            mode: self.composer_mode().clone(),
            ..Unsent::default()
        }
    }

    /// `sent`, written in `room_id`, has gone out by another way than
    /// [`Workspace::send`]: it goes from where it stands, which is the
    /// composer or, once the room was left, the room's draft. What was written
    /// since stays. Returns whether the room is still open.
    pub(super) fn forget_sent(
        &mut self,
        room_id: &str,
        sent: &Draft,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.sync_draft(cx);
        let open = self.composer_room() == Some(room_id);
        if self.drafts.sent(room_id, sent) {
            self.write_drafts_soon(cx);
            if open {
                self.restore_draft(Some(room_id), window, cx);
                self.stop_typing(cx);
            }
        }
        open
    }

    /// Adds `draft` to what is being written in `room_id`: to its composer if
    /// the room is open, else to its draft.
    pub(super) fn add_to_draft(
        &mut self,
        room_id: &str,
        draft: Draft,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sync_draft(cx);
        self.drafts.add(room_id, draft);
        self.write_drafts_soon(cx);
        if self.composer_room() == Some(room_id) {
            self.restore_draft(Some(room_id), window, cx);
            cx.notify();
        }
    }

    /// [`Drafts::reply_privately`], in the composer if `room_id` is open.
    pub(super) fn quote_in_draft(
        &mut self,
        room_id: &str,
        quote: PrivateQuote,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sync_draft(cx);
        // An edit is not in the draft: it gives way to the reply.
        if self.composer_room() == Some(room_id) && self.is_editing() {
            self.cancel_mode(window, cx);
        }
        self.drafts.reply_privately(room_id, quote);
        self.write_drafts_soon(cx);
        if self.composer_room() == Some(room_id) {
            self.restore_draft(Some(room_id), window, cx);
            cx.notify();
        }
    }

    /// Empties the composer for `request`, which sends what was `written` in
    /// it. If it fails, that comes back.
    pub(super) fn send_written(
        &mut self,
        room_id: &str,
        written: Unsent,
        request: CoreFuture<()>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.notice = None;
        self.clear_mentions();
        self.set_composer_mode(ComposerMode::Send);
        self.composer
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.stop_typing(cx);
        self.timeline
            .update(cx, |timeline, cx| timeline.jump_to_latest(cx));
        self.give_back_unless_sent(room_id, written, request, window, cx);
        cx.notify();
    }

    /// Sends a voice message, which answers the one in `mode`.
    pub(super) fn send_voice(
        &mut self,
        room_id: &str,
        clip: VoiceClip,
        mode: ComposerMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.notice = None;
        let request = self.state.read(cx).core().send_voice_message(
            room_id.to_owned(),
            None,
            clip.clone(),
            mode.reply_id(),
        );
        let written = Unsent {
            mode,
            voice: Some(clip),
            ..Unsent::default()
        };
        self.give_back_unless_sent(room_id, written, request, window, cx);
        self.timeline
            .update(cx, |timeline, cx| timeline.jump_to_latest(cx));
        cx.notify();
    }

    /// Waits for `request`, which sends what was `written` in `room_id`.
    fn give_back_unless_sent(
        &self,
        room_id: &str,
        written: Unsent,
        request: CoreFuture<()>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let place = Place::new(room_id, None, cx);
        cx.spawn_in(window, async move |this, cx| {
            let Err(err) = request.await else {
                return;
            };
            tracing::warn!("sending failed: {err:#}");
            let message = Unsent {
                error: format!("{err:#}"),
                ..written
            };
            unsent_model::give_back(&this, place, message, cx, Self::not_sent);
        })
        .detach();
    }

    /// `message` was not sent and has no place in the timeline: it goes back
    /// into the composer or the draft of its room. If something else is being
    /// written there, it waits above the composer.
    pub(super) fn not_sent(
        &mut self,
        place: Place,
        message: Unsent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sync_draft(cx);
        let open = self.composer_room() == Some(&place.room_id);
        if !open {
            self.state
                .update(cx, |state, cx| state.tell_not_sent(&place, &message, cx));
        }
        let staged = open && self.attachments.read(cx).has_staged();
        let mode = open.then(|| self.composer_mode());
        if self.drafts.takes(&place.room_id, &message, mode, staged) {
            // The bar of a message that waits tells the reason itself.
            if open {
                self.set_notice(message.error_text(), false, cx);
            }
            self.put_back(&place.room_id, message, window, cx);
        } else {
            unsent_model::keep(place, message, cx);
        }
    }

    /// Adds a message that was not sent to what is being written in `room_id`,
    /// which is open if the message has files. A voice message is sent again.
    pub(super) fn put_back(
        &mut self,
        room_id: &str,
        mut message: Unsent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(clip) = message.voice.take() {
            self.send_voice(room_id, clip, message.mode, window, cx);
            return;
        }
        let files = std::mem::take(&mut message.files);
        if !files.is_empty() {
            self.attachments
                .update(cx, |attachments, cx| attachments.stage_again(files, cx));
        }
        self.add_to_draft(room_id, message.into(), window, cx);
    }

    /// What is typed in an edit is written soon, as a draft is. An edit that is saved, cancelled or
    /// whose message was deleted goes from the disk at once.
    pub(super) fn edits_changed(&mut self, cx: &mut Context<Self>) {
        if self.edits.read(cx).lacks_one_of(self.drafts.edits()) {
            self.write_drafts(cx);
        } else {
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
        self.drafts.set_edits(self.edits.read(cx));
        if !self.drafts.is_dirty() {
            return;
        }
        let Some(json) = self.drafts.take_json() else {
            return;
        };
        let path = self.state.read(cx).core().drafts_file();
        let write = self.draft_writes.begin();
        let write = cx.background_spawn(async move { write(&path, &json) });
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
        self.clear_mentions();
        self.mentions = draft
            .mentions
            .iter()
            .map(|(label, target)| diddy_core::Mention {
                label: label.clone(),
                target: target.clone(),
            })
            .collect();
        self.set_composer_mode(draft.mode());
        self.composer
            .update(cx, |input, cx| input.set_value(draft.text, window, cx));
    }

    pub(super) fn on_workspace_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use gpui::Focusable as _;
        if self.state.read(cx).selected_room.is_none() {
            return;
        }
        let thread = self
            .thread_panel()
            .and_then(|panel| panel.read(cx).composer_with_keyboard(window, cx));
        let input = thread.unwrap_or_else(|| self.composer.clone());
        let composer = input.focus_handle(cx);
        let within = |name: &str| {
            let contexts = window.context_stack();
            contexts.iter().any(|context| context.contains(name))
        };
        let keyboard = Keyboard {
            in_field: within("TextInput") || within("EmojiPicker"),
            covered: self.covered(window, cx),
            on_control: window.focused(cx).is_some_and(|focus| focus.tab_stop),
            composer_shown: composer.is_rendered(window),
        };
        let Some(key) = room_key(&event.keystroke, keyboard) else {
            return;
        };
        if key == RoomKey::MarkRead {
            self.mark_open_room_read(window, cx);
            return;
        }
        composer.focus(window, cx);
        input.update(cx, |input, cx| match &key {
            RoomKey::Paste => input.paste_clipboard(window, cx),
            RoomKey::Type(text) => input.insert(text, window, cx),
            RoomKey::EditLast => cx.emit(InputEvent::PressUp),
            RoomKey::MarkRead => {}
        });
        cx.stop_propagation();
    }

    /// Escape in a room marks it read, unless something else was closed by it.
    pub(super) fn mark_open_room_read(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.covered(window, cx) {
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

/// Where the keyboard is when a key reaches the workspace.
#[derive(Clone, Copy, Debug, Default)]
struct Keyboard {
    /// In a text field or an emoji picker, which have taken what they want
    /// already.
    in_field: bool,
    /// Something lies over the room ([`Workspace::covered`]).
    covered: bool,
    /// On a button or another control that Tab stops at.
    on_control: bool,
    /// The message field, of the thread one is in or else of the room, is on
    /// the screen: a room one may not write in has none, and neither has a
    /// call without its chat.
    composer_shown: bool,
}

/// What a key does that nothing in the room wanted.
#[derive(Clone, Debug, PartialEq, Eq)]
enum RoomKey {
    MarkRead,
    /// The arrow up of the message field: edits the last message if nothing is typed.
    EditLast,
    /// Goes into the message field, like [`Type`](Self::Type).
    Paste,
    Type(String),
}

fn room_key(keystroke: &Keystroke, keyboard: Keyboard) -> Option<RoomKey> {
    if keyboard.in_field || keyboard.covered {
        return None;
    }
    if keystroke.key == "escape" {
        return Some(RoomKey::MarkRead);
    }
    // Space presses the control once it is let go, if the focus has not moved.
    if !keyboard.composer_shown || (keyboard.on_control && keystroke.key == "space") {
        return None;
    }
    let modifiers = keystroke.modifiers;
    if keystroke.key == "v" && (modifiers.control || modifiers.platform) {
        return Some(RoomKey::Paste);
    }
    if keystroke.key == "up" && !modifiers.modified() {
        return Some(RoomKey::EditLast);
    }
    typed_text(
        keystroke.key_char.as_deref(),
        modifiers.control,
        modifiers.alt,
        modifiers.platform,
    )
    .map(RoomKey::Type)
}

/// Whether a key press that reached the workspace without a focused field is
/// text to hand to the composer: a printable character without Ctrl, Alt or
/// the platform key (Shift is fine). Returns the text.
fn typed_text(key_char: Option<&str>, control: bool, alt: bool, platform: bool) -> Option<String> {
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
    use crate::unsaved_edit_model::{EditPlace, UnsavedEdit};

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

    fn private_quote() -> PrivateQuote {
        PrivateQuote {
            room_id: "!group:x".into(),
            event_id: "$q".into(),
            sender_id: "@al:x".into(),
            sender: "Al".into(),
            snippet: "hey".into(),
            via: vec!["x".into()],
        }
    }

    #[test]
    fn a_private_quote_takes_the_place_of_the_reply_and_keeps_what_was_typed() {
        let mut drafts = Drafts::default();
        drafts.set(
            "!dm:x",
            Draft {
                text: "about that @Bo".into(),
                mentions: vec![("@Bo".into(), "@bo:x".into())],
                reply: Some(DraftReply {
                    event_id: "$old".into(),
                    sender: "Al".into(),
                    sender_id: "@al:x".into(),
                    snippet: "old".into(),
                    elsewhere: None,
                }),
            },
        );
        drafts.reply_privately("!dm:x", private_quote());
        let draft = drafts.get("!dm:x").unwrap();
        assert_eq!(draft.text, "about that @Bo");
        assert_eq!(draft.mentions.len(), 1);
        assert_eq!(draft.mode(), ComposerMode::ReplyPrivately(private_quote()));
        // A quote alone is worth keeping.
        drafts.reply_privately("!new:x", private_quote());
        assert!(drafts.get("!new:x").is_some());
    }

    #[test]
    fn a_private_quote_survives_the_file_and_old_files_load() {
        let mut drafts = Drafts::default();
        drafts.reply_privately("!dm:x", private_quote());
        let json = drafts.take_json().unwrap();
        let read = Drafts::from_file(serde_json::from_str(&json).unwrap());
        assert_eq!(read.get("!dm:x"), drafts.get("!dm:x"));

        let old = r#"{"drafts":{"!a:x":{"text":"hi","reply":{"event_id":"$e",
            "sender":"Al","sender_id":"@al:x","snippet":"hey"}}}}"#;
        let read = Drafts::from_file(serde_json::from_str(old).unwrap());
        let mode = read.get("!a:x").unwrap().mode();
        assert_eq!(mode.reply_id().as_deref(), Some("$e"));
    }

    #[test]
    fn scheduling_only_clears_the_same_mention_target() {
        let sent = Draft {
            mentions: vec![("@Al".into(), "@al:x".into())],
            ..draft("hello @Al")
        };
        let changed = Draft {
            mentions: vec![("@Al".into(), "@al:y".into())],
            ..sent.clone()
        };
        let mut drafts = Drafts::default();
        drafts.set("!a:x", changed.clone());
        assert!(!drafts.sent("!a:x", &sent));
        assert_eq!(drafts.get("!a:x"), Some(&changed));

        drafts.set("!a:x", sent.clone());
        assert!(drafts.sent("!a:x", &sent));
        assert_eq!(drafts.get("!a:x"), None);
    }

    #[test]
    fn what_was_sent_goes_from_its_own_room_only() {
        let reply = |event_id: &str| {
            Some(DraftReply {
                event_id: event_id.into(),
                sender: "Al".into(),
                sender_id: "@al:x".into(),
                snippet: "hey".into(),
                elsewhere: None,
            })
        };
        let sent = Draft {
            text: "see you at 8".into(),
            mentions: vec![("@Al".into(), "@al:x".into())],
            reply: reply("$1"),
        };
        let mut drafts = Drafts::default();
        drafts.set("!a:x", sent.clone());
        drafts.set("!b:x", draft("see you at 8"));
        drafts.set("!c:x", draft("something else"));
        assert!(drafts.sent("!a:x", &sent));
        assert_eq!(drafts.get("!a:x"), None);
        assert_eq!(drafts.get("!b:x"), Some(&draft("see you at 8")));
        // Nothing there any more, or something else by now.
        assert!(!drafts.sent("!a:x", &sent));
        assert!(!drafts.sent("!c:x", &sent));
        assert_eq!(drafts.get("!c:x"), Some(&draft("something else")));

        // Another message is being answered by now: that stays.
        let answering = Draft {
            reply: reply("$2"),
            ..sent.clone()
        };
        drafts.set("!a:x", answering);
        assert!(drafts.sent("!a:x", &sent));
        assert_eq!(
            drafts.get("!a:x"),
            Some(&Draft {
                reply: reply("$2"),
                ..Draft::default()
            })
        );
    }

    #[test]
    fn what_comes_back_joins_the_draft() {
        let mut drafts = Drafts::default();
        let named = Draft {
            text: "ask @Al".into(),
            mentions: vec![("@Al".into(), "@al:x".into())],
            reply: None,
        };
        drafts.add("!a:x", named.clone());
        assert_eq!(drafts.get("!a:x"), Some(&named));
        drafts.set("!b:x", draft("first "));
        drafts.add("!b:x", named.clone());
        assert_eq!(
            drafts.get("!b:x"),
            Some(&Draft {
                text: "first\nask @Al".into(),
                ..named
            })
        );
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
    fn an_older_write_does_not_replace_a_newer_one() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("drafts.json");
        let mut writes = Writes::default();
        let (first, second, third) = (writes.begin(), writes.begin(), writes.begin());
        second(&path, "second").unwrap();
        first(&path, "first").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "second");
        third(&path, "third").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "third");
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
                    elsewhere: None,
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
    fn a_restart_keeps_the_most_recently_changed_drafts() {
        let mut drafts = Drafts::default();
        for n in 0..MAX_DRAFTS {
            drafts.set(&format!("!{n:03}:x"), draft("text"));
        }
        drafts.set("!000:x", draft("updated"));
        let json = drafts.take_json().unwrap();
        let mut again = Drafts::from_file(serde_json::from_str(&json).unwrap());
        again.set("!new:x", draft("new"));

        assert_eq!(again.map.len(), MAX_DRAFTS);
        assert_eq!(again.get("!001:x"), None);
        assert_eq!(again.get("!000:x"), Some(&draft("updated")));
        assert_eq!(again.get("!new:x"), Some(&draft("new")));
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
    fn a_thread_and_its_room_keep_their_own_drafts() {
        let mut drafts = Drafts::default();
        assert!(drafts.set("!a:x", draft("room")));
        assert!(drafts.set_thread("!a:x", "$1", draft("first")));
        assert!(drafts.set_thread("!a:x", "$2", draft("second")));
        assert!(drafts.set_thread("!b:x", "$1", draft("elsewhere")));
        let text = |draft: Option<&Draft>| draft.map(|draft| draft.text.clone());
        assert_eq!(text(drafts.get("!a:x")).as_deref(), Some("room"));
        assert_eq!(text(drafts.thread("!a:x", "$1")).as_deref(), Some("first"));
        assert_eq!(text(drafts.thread("!a:x", "$2")).as_deref(), Some("second"));
        assert_eq!(
            text(drafts.thread("!b:x", "$1")).as_deref(),
            Some("elsewhere")
        );

        drafts.take_json();
        assert!(!drafts.set_thread("!a:x", "$1", draft("first")));
        assert!(!drafts.is_dirty());
        assert!(drafts.set_thread("!a:x", "$1", draft(" ")));
        assert!(drafts.is_dirty());
        assert_eq!(drafts.thread("!a:x", "$1"), None);
        assert_eq!(text(drafts.get("!a:x")).as_deref(), Some("room"));
        assert_eq!(text(drafts.thread("!a:x", "$2")).as_deref(), Some("second"));
    }

    #[test]
    fn a_thread_draft_survives_the_file() {
        let mut drafts = Drafts::default();
        let answer = Draft {
            text: "ask @Al".into(),
            mentions: vec![("@Al".into(), "@al:x".into())],
            reply: Some(DraftReply {
                event_id: "$e".into(),
                sender: "Al".into(),
                sender_id: "@al:x".into(),
                snippet: "hey".into(),
                elsewhere: None,
            }),
        };
        drafts.set_thread("!a:x", "$1", answer.clone());
        let json = drafts.take_json().unwrap();
        let read = Drafts::from_file(serde_json::from_str(&json).unwrap());
        assert_eq!(read.thread("!a:x", "$1"), Some(&answer));
        assert_eq!(read.get("!a:x"), None);
        assert!(!read.is_dirty());

        // Back into the composer of the thread, and from there a draft again.
        assert_eq!(Draft::from(Unsent::from(answer.clone())), answer);

        let old = r#"{"drafts":{"!a:x":{"text":"hi"}}}"#;
        let read = Drafts::from_file(serde_json::from_str(old).unwrap());
        assert_eq!(read.get("!a:x"), Some(&draft("hi")));
        assert_eq!(read.thread("!a:x", "$1"), None);
    }

    #[test]
    fn an_unsaved_edit_survives_the_file_and_is_no_draft() {
        let here = EditPlace::room("!a:x");
        let mut edits = UnsavedEdits::default();
        edits.keep(
            &here,
            UnsavedEdit {
                event_id: "$e".into(),
                text: "the new text".into(),
                mentions: Vec::new(),
                original: "old".into(),
                named: Vec::new(),
                seen: vec!["old".into()],
            },
        );
        let mut drafts = Drafts::default();
        drafts.set_edits(&edits);
        assert!(drafts.is_dirty());
        let json = drafts.take_json().unwrap();
        drafts.set_edits(&edits);
        assert!(!drafts.is_dirty());

        let read = Drafts::from_file(serde_json::from_str(&json).unwrap());
        assert_eq!(read.edits(), &edits);
        assert_eq!(read.get("!a:x"), None);
        assert!(!read.is_dirty());

        // A file without them is as before, for older versions too.
        drafts.set_edits(&UnsavedEdits::default());
        assert_eq!(drafts.take_json().as_deref(), Some(r#"{"drafts":{}}"#));
    }

    #[test]
    fn too_many_threads_drop_the_oldest_thread_and_no_room() {
        let mut drafts = Drafts::default();
        drafts.set("!a:x", draft("room"));
        for n in 0..MAX_DRAFTS {
            drafts.set_thread("!a:x", &format!("${n:03}"), draft("text"));
        }
        drafts.set_thread("!a:x", "$000", draft("updated"));
        let json = drafts.take_json().unwrap();
        let mut again = Drafts::from_file(serde_json::from_str(&json).unwrap());
        again.set_thread("!a:x", "$new", draft("new"));

        assert_eq!(again.threads.len(), MAX_DRAFTS);
        assert_eq!(again.thread("!a:x", "$001"), None);
        assert_eq!(again.thread("!a:x", "$000"), Some(&draft("updated")));
        assert_eq!(again.get("!a:x"), Some(&draft("room")));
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

    /// The keyboard in a room with a message field, on nothing in particular.
    const IN_ROOM: Keyboard = Keyboard {
        in_field: false,
        covered: false,
        on_control: false,
        composer_shown: true,
    };

    fn typed(key: &str, text: &str) -> Keystroke {
        Keystroke {
            key: key.into(),
            key_char: Some(text.into()),
            ..Keystroke::default()
        }
    }

    fn pressed(key: &'static str) -> Keystroke {
        Keystroke::parse(key).unwrap()
    }

    #[test]
    fn typing_in_a_room_goes_to_the_message_field() {
        let write = |text: &str| Some(RoomKey::Type(text.into()));
        assert_eq!(room_key(&typed("a", "a"), IN_ROOM), write("a"));
        assert_eq!(room_key(&typed("space", " "), IN_ROOM), write(" "));
        assert_eq!(room_key(&pressed("ctrl-v"), IN_ROOM), Some(RoomKey::Paste));
        assert_eq!(room_key(&pressed("cmd-v"), IN_ROOM), Some(RoomKey::Paste));
        assert_eq!(
            room_key(&pressed("escape"), IN_ROOM),
            Some(RoomKey::MarkRead)
        );
        assert_eq!(room_key(&pressed("up"), IN_ROOM), Some(RoomKey::EditLast));
        assert_eq!(room_key(&pressed("alt-up"), IN_ROOM), None);
        assert_eq!(room_key(&pressed("ctrl-k"), IN_ROOM), None);
        assert_eq!(room_key(&pressed("enter"), IN_ROOM), None);
    }

    #[test]
    fn space_presses_the_control_it_is_on() {
        let on_control = Keyboard {
            on_control: true,
            ..IN_ROOM
        };
        assert_eq!(room_key(&typed("space", " "), on_control), None);
        // Letters press nothing: after a click on a button one goes on writing.
        assert_eq!(
            room_key(&typed("a", "a"), on_control),
            Some(RoomKey::Type("a".into()))
        );
    }

    #[test]
    fn nothing_is_written_behind_what_lies_over_the_room() {
        let elsewhere = [
            Keyboard {
                covered: true,
                ..IN_ROOM
            },
            Keyboard {
                in_field: true,
                ..IN_ROOM
            },
        ];
        for keyboard in elsewhere {
            let keys = ["ctrl-v", "up", "escape"].map(pressed);
            for key in keys.into_iter().chain([typed("a", "a")]) {
                assert_eq!(room_key(&key, keyboard), None, "{key:?} {keyboard:?}");
            }
        }
    }

    #[test]
    fn nothing_is_written_into_a_message_field_that_is_not_shown() {
        let hidden = Keyboard {
            composer_shown: false,
            ..IN_ROOM
        };
        assert_eq!(room_key(&typed("a", "a"), hidden), None);
        assert_eq!(room_key(&pressed("ctrl-v"), hidden), None);
        assert_eq!(room_key(&pressed("up"), hidden), None);
        // A room one may not write in can still be marked read.
        assert_eq!(
            room_key(&pressed("escape"), hidden),
            Some(RoomKey::MarkRead)
        );
    }
}
