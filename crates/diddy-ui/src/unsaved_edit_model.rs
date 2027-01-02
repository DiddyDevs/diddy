//! Messages that are being edited, with the text that is not saved yet: in the room where they
//! stand, in a thread in its composer. What was typed stays here when the editor goes because
//! another room, thread or message took its place, and is there again when the user is back. It
//! belongs to its message and is never a draft, which would send it as a new one.
//!
//! An edit leaves with its save, when it is cancelled, or once its message is seen to be gone. The workspace
//! writes them to the disk with the drafts, for each account on its own.

use diddy_core::{EventContent, EventItem, Mention};
use serde::{Deserialize, Serialize};

use crate::message_model::{ComposerMode, outgoing_text};
use crate::unsent_model::{Unsent, joined};

#[cfg(test)]
mod spec;

/// The most edits that are kept; the ones changed longest ago are forgotten beyond that.
const MAX_EDITS: usize = 50;

/// Where a message is edited: in its room or in a thread of it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EditPlace {
    pub room_id: String,
    /// The first message of the thread.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_root: Option<String>,
}

impl EditPlace {
    pub fn room(room_id: &str) -> Self {
        Self {
            room_id: room_id.to_owned(),
            thread_root: None,
        }
    }
}

/// Whether the message is deleted or past the retention time of its room. Nothing of it stays.
fn is_gone(event: &EventItem, expired_before_ms: Option<u64>) -> bool {
    let deleted = matches!(event.content, EventContent::Redacted { .. });
    deleted || event.expired(expired_before_ms)
}

/// The new text of a message as it stands in the editor.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnsavedEdit {
    pub event_id: String,
    pub text: String,
    /// The people, rooms and custom emoji in the text.
    #[serde(default)]
    pub mentions: Vec<Mention>,
    /// What the message said and whom it linked to, to tell whether anything
    /// changed.
    pub original: String,
    #[serde(default)]
    pub named: Vec<Mention>,
    /// The texts of the message that the user knows while editing: the one this began with, and
    /// those saved from here since. Any other came from elsewhere, and saving would overwrite it
    /// unseen. An edit that an older version kept has none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub seen: Vec<String>,
}

impl UnsavedEdit {
    /// An edit of `event` in which nothing is changed yet. `None` if it cannot be edited.
    pub fn of(event: &EventItem) -> Option<Self> {
        let ComposerMode::Edit {
            event_id,
            original,
            named,
            seen,
        } = ComposerMode::edit(event)?
        else {
            return None;
        };
        Some(Self {
            event_id,
            text: original.clone(),
            mentions: named.clone(),
            original,
            named,
            seen,
        })
    }

    /// The mode of a composer that holds it.
    pub fn mode(&self) -> ComposerMode {
        ComposerMode::Edit {
            event_id: self.event_id.clone(),
            original: self.original.clone(),
            named: self.named.clone(),
            seen: self.seen.clone(),
        }
    }

    /// Where `text` is one the user knows.
    fn seen_at(&self, text: &str) -> Option<usize> {
        (self.seen.iter()).position(|seen| seen.trim() == text.trim())
    }

    /// An edit of `event`, its message, as it is now, if that no longer says what the user knows:
    /// it was changed elsewhere, and saving this one overwrites that.
    pub fn newer(&self, event: &EventItem) -> Option<Self> {
        let now = Self::of(event)?;
        let unseen = !self.seen.is_empty() && self.seen_at(&now.original).is_none();
        unseen.then_some(now)
    }

    /// `body`, the text as it goes out, is being saved.
    pub fn saving(&mut self, body: String) {
        if !self.seen.is_empty() {
            self.seen.push(body);
        }
    }

    /// Whether there is something to save, so that its loss would matter.
    fn changes_message(&self) -> bool {
        let original = (self.original.as_str(), self.named.as_slice());
        outgoing_text(&self.text, &self.mentions, Some(original)).is_some()
    }

    /// The same text for the message as it is in `now`. The user has not seen that one yet.
    fn rebased(self, now: &Self) -> Self {
        Self {
            original: now.original.clone(),
            named: now.named.clone(),
            ..self
        }
    }

    /// The edit once `event`, its message, is there or has changed. `None` ends it: the message is
    /// deleted or past the room's retention time. One that came back and is `untouched` since may
    /// be older than the message, which was changed elsewhere, maybe to the very same text.
    pub fn follow(
        self,
        event: &EventItem,
        expired_before_ms: Option<u64>,
        untouched: bool,
    ) -> Option<Self> {
        if is_gone(event, expired_before_ms) {
            return None;
        }
        let Some(now) = Self::of(event) else {
            return Some(self);
        };
        let mut edit = self;
        // What it said before would be as unexpected as anything else from now on.
        if let Some(at) = edit.seen_at(&now.original) {
            edit.seen.drain(..at);
        }
        if untouched {
            return Some(edit.rebased(&now)).filter(Self::changes_message);
        }
        Some(edit)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Kept {
    #[serde(flatten)]
    place: EditPlace,
    /// Something else was begun in its place since: it is back when its message is edited again,
    /// but does not open by itself.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    aside: bool,
    #[serde(flatten)]
    edit: UnsavedEdit,
}

impl Kept {
    fn is(&self, place: &EditPlace, event_id: &str) -> bool {
        self.place == *place && self.edit.event_id == event_id
    }
}

/// The unsaved edits of one account, the one changed last at the end. Of each place at most one is
/// open, the others are aside.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct UnsavedEdits {
    kept: Vec<Kept>,
}

impl UnsavedEdits {
    pub fn is_empty(&self) -> bool {
        self.kept.is_empty()
    }

    /// What was typed for the message and not saved.
    pub fn get(&self, place: &EditPlace, event_id: &str) -> Option<&UnsavedEdit> {
        let kept = self.kept.iter().find(|kept| kept.is(place, event_id))?;
        Some(&kept.edit)
    }

    /// The edit that was open when `place` was left.
    pub fn open(&self, place: &EditPlace) -> Option<&UnsavedEdit> {
        let open = |kept: &&Kept| !kept.aside && kept.place == *place;
        self.kept.iter().find(open).map(|kept| &kept.edit)
    }

    /// The user edits a message of `place`, which is now as in `message`. Returns what the editor
    /// starts with: what was typed for it before, if there is something.
    pub fn begin(&mut self, place: &EditPlace, message: UnsavedEdit) -> UnsavedEdit {
        self.set_aside(place);
        let edit = match self.get(place, &message.event_id) {
            Some(kept) => kept.clone().rebased(&message),
            None => return message,
        };
        self.keep(place, edit.clone());
        edit
    }

    /// The editor of `place` holds `edit`. Without a change there is nothing to keep.
    pub fn keep(&mut self, place: &EditPlace, edit: UnsavedEdit) {
        self.forget(place, &edit.event_id);
        if !edit.changes_message() {
            return;
        }
        self.set_aside(place);
        self.kept.push(Kept {
            place: place.clone(),
            aside: false,
            edit,
        });
        self.limit();
    }

    /// Something else takes the place of the editor.
    pub fn set_aside(&mut self, place: &EditPlace) {
        for kept in &mut self.kept {
            kept.aside |= kept.place == *place;
        }
    }

    /// The edit was cancelled, or its text went out.
    pub fn forget(&mut self, place: &EditPlace, event_id: &str) {
        self.kept.retain(|kept| !kept.is(place, event_id));
    }

    /// The messages of a room that are kept here and gone by now, as far as `message` has them
    /// loaded: also those edited in a thread of it, and those that were set aside.
    pub fn gone<'a>(
        &self,
        room_id: &str,
        message: impl Fn(&str) -> Option<&'a EventItem>,
        expired_before_ms: Option<u64>,
    ) -> Vec<String> {
        (self.kept.iter())
            .filter(|kept| kept.place.room_id == room_id)
            .map(|kept| &kept.edit.event_id)
            .filter(|id| message(id).is_some_and(|event| is_gone(event, expired_before_ms)))
            .cloned()
            .collect()
    }

    /// Forgets the edits of the messages in `gone`, wherever in the room they were begun.
    pub fn forget_gone(&mut self, room_id: &str, gone: &[String]) {
        self.kept.retain(|kept| {
            let is_gone = gone.contains(&kept.edit.event_id);
            !(is_gone && kept.place.room_id.as_str() == room_id)
        });
    }

    /// Whether an edit that `before` has is not here any more.
    pub fn lacks_one_of(&self, before: &Self) -> bool {
        let lacks = |kept: &Kept| self.get(&kept.place, &kept.edit.event_id).is_none();
        before.kept.iter().any(lacks)
    }

    /// A save that failed, as it goes back into the composer of `place`. What was typed for the
    /// same message since comes first, as it would be replaced otherwise.
    pub fn put_back(&self, place: &EditPlace, failed: Unsent) -> Unsent {
        let ComposerMode::Edit { event_id, .. } = &failed.mode else {
            return failed;
        };
        let newer = self.get(place, event_id);
        let Some(newer) = newer.filter(|newer| newer.text != failed.text) else {
            return failed;
        };
        let mut mentions = newer.mentions.clone();
        for mention in &failed.mentions {
            if !mentions.contains(mention) {
                mentions.push(mention.clone());
            }
        }
        Unsent {
            text: joined(&newer.text, &failed.text),
            mentions,
            mode: newer.mode(),
            ..failed
        }
    }

    /// The message says what is in `sent` now. What was typed since stays, as a change of that.
    /// Returns whether nothing was, which ends the edit.
    pub fn saved(&mut self, place: &EditPlace, sent: &UnsavedEdit) -> bool {
        let found = (self.kept.iter_mut()).find(|kept| kept.is(place, &sent.event_id));
        let Some(kept) = found else {
            return false;
        };
        kept.edit.original = sent.text.clone();
        kept.edit.named = sent.mentions.clone();
        if kept.edit.changes_message() {
            return false;
        }
        self.forget(place, &sent.event_id);
        true
    }

    /// Forgets the oldest if there are too many.
    pub fn limit(&mut self) {
        let over = self.kept.len().saturating_sub(MAX_EDITS);
        self.kept.drain(..over);
    }
}

#[cfg(test)]
mod tests {
    use diddy_core::ItemKind;

    use super::*;

    fn message(id: &str, text: &str) -> EventItem {
        let ItemKind::Event(mut event) = crate::message_model::tests::event(id, true, true).kind
        else {
            unreachable!()
        };
        if let EventContent::Message { body, .. } = &mut event.content {
            *body = text.into();
        }
        event
    }

    fn edit(id: &str, text: &str) -> UnsavedEdit {
        UnsavedEdit {
            text: text.into(),
            ..UnsavedEdit::of(&message(id, "old")).unwrap()
        }
    }

    fn named(label: &str, target: &str) -> Mention {
        Mention {
            label: label.into(),
            target: target.into(),
        }
    }

    fn thread(root: &str) -> EditPlace {
        EditPlace {
            thread_root: Some(root.into()),
            ..EditPlace::room("!a:x")
        }
    }

    #[test]
    fn only_a_changed_text_is_kept() {
        let here = EditPlace::room("!a:x");
        let mut edits = UnsavedEdits::default();
        for text in ["old", " old\n", "", "  "] {
            edits.keep(&here, edit("1", text));
            assert!(edits.is_empty(), "{text:?}");
        }
        edits.keep(&here, edit("1", "new"));
        assert_eq!(edits.open(&here), Some(&edit("1", "new")));
        // Typed back to what the message says.
        edits.keep(&here, edit("1", "old"));
        assert!(edits.is_empty());

        // The same text, but it names somebody else.
        let other = UnsavedEdit {
            original: "hi @Al".into(),
            named: vec![named("@Al", "@al:one.org")],
            mentions: vec![named("@Al", "@al:two.org")],
            ..edit("1", "hi @Al")
        };
        edits.keep(&here, other.clone());
        assert_eq!(edits.get(&here, "$1"), Some(&other));
    }

    #[test]
    fn an_edit_stays_with_its_room_and_thread() {
        let places = [EditPlace::room("!a:x"), EditPlace::room("!b:x")];
        let places = [&places[0], &places[1], &thread("$t"), &thread("$u")];
        let mut edits = UnsavedEdits::default();
        for (n, place) in places.into_iter().enumerate() {
            assert_eq!(edits.open(place), None);
            edits.keep(place, edit("1", &format!("new {n}")));
        }
        for (n, place) in places.into_iter().enumerate() {
            assert_eq!(edits.open(place), Some(&edit("1", &format!("new {n}"))));
        }
        edits.forget(places[2], "$1");
        assert_eq!(edits.open(places[2]), None);
        assert!(edits.open(places[0]).is_some() && edits.open(places[3]).is_some());
    }

    #[test]
    fn another_edit_sets_the_first_aside_until_its_message_is_edited_again() {
        let here = EditPlace::room("!a:x");
        let begin = |edits: &mut UnsavedEdits, id, text| {
            edits.begin(&here, UnsavedEdit::of(&message(id, text)).unwrap())
        };
        let mut edits = UnsavedEdits::default();
        edits.keep(&here, edit("1", "new"));
        assert_eq!(begin(&mut edits, "2", "old").text, "old");
        // Nothing was typed in the second one, and the first does not open by itself.
        assert_eq!(edits.open(&here), None);
        // Its message was changed meanwhile.
        let again = begin(&mut edits, "1", "changed elsewhere");
        assert_eq!(again.text, "new");
        assert_eq!(again.original, "changed elsewhere");
        assert_eq!(edits.open(&here), Some(&again));
        // And now it says the same.
        let same = begin(&mut edits, "1", "new");
        assert_eq!((same.text.as_str(), same.original.as_str()), ("new", "new"));
        assert!(edits.is_empty());
    }

    #[test]
    fn a_save_ends_the_edit_unless_something_was_typed_since() {
        let here = EditPlace::room("!a:x");
        let mut edits = UnsavedEdits::default();
        edits.keep(&here, edit("1", "new "));
        assert!(!edits.saved(&EditPlace::room("!b:x"), &edit("1", "new")));
        assert!(!edits.saved(&here, &edit("2", "new")));
        assert!(edits.saved(&here, &edit("1", "new")));
        assert!(edits.is_empty());
        // Cancelled before the answer came.
        assert!(!edits.saved(&here, &edit("1", "new")));

        edits.keep(&here, edit("1", "newer"));
        assert!(!edits.saved(&here, &edit("1", "new")));
        let kept = edits.open(&here).unwrap();
        assert_eq!(
            (kept.text.as_str(), kept.original.as_str()),
            ("newer", "new")
        );
    }

    #[test]
    fn an_edit_follows_its_message() {
        let typed = edit("1", "new");
        let same = message("1", "old");
        assert_eq!(typed.clone().follow(&same, None, true), Some(typed.clone()));

        let changed = message("1", "changed elsewhere");
        let now = typed.clone().follow(&changed, None, true).unwrap();
        assert_eq!(now.text, "new");
        assert_eq!(now.original, "changed elsewhere");
        assert_eq!(now.newer(&changed).unwrap().text, "changed elsewhere");
        // Somebody is typing: nothing moves under them.
        let busy = typed.clone().follow(&changed, None, false);
        assert_eq!(busy, Some(typed.clone()));

        let saved = message("1", "new");
        assert_eq!(typed.clone().follow(&saved, None, true), None);
        assert!(typed.clone().follow(&saved, None, false).is_some());

        for untouched in [true, false] {
            let mut deleted = message("1", "old");
            deleted.content = EventContent::Redacted { reason: None };
            assert_eq!(typed.clone().follow(&deleted, None, untouched), None);
            assert_eq!(typed.clone().follow(&same, Some(1), untouched), None);
        }
    }

    #[test]
    fn an_edit_tells_a_change_elsewhere_from_its_own_saves() {
        let newer = |edit: &UnsavedEdit, says: &str| {
            let now = edit.newer(&message("1", says));
            now.map(|now| (now.text, now.original))
        };
        let changed = Some(("elsewhere".to_owned(), "elsewhere".to_owned()));
        let mut typed = edit("1", "one :smile: ");
        for says in ["old", " old\n"] {
            assert_eq!(newer(&typed, says), None, "{says:?}");
        }
        assert_eq!(newer(&typed, "elsewhere"), changed);

        // The message says what went out, which is not quite what was typed.
        typed.saving("one 😄".into());
        for says in ["old", "one 😄"] {
            assert_eq!(newer(&typed, says), None, "{says:?}");
        }
        assert_eq!(newer(&typed, "elsewhere"), changed);
        // Once it does, the text before that is news.
        typed = typed.follow(&message("1", "one 😄"), None, false).unwrap();
        assert_eq!(newer(&typed, "one 😄"), None);
        assert!(newer(&typed, "old").is_some());

        // Going on with the new text, there is nothing to tell any more.
        let now = typed.newer(&message("1", "elsewhere")).unwrap();
        assert_eq!(newer(&now, "elsewhere"), None);
        assert!(!now.changes_message());
    }

    #[test]
    fn a_change_elsewhere_is_told_until_the_edit_ends() {
        let here = EditPlace::room("!a:x");
        let changed = message("1", "elsewhere");
        let mut edits = UnsavedEdits::default();
        edits.keep(&here, edit("1", "new"));
        // Edited again, after a restart.
        let json = serde_json::to_string(&edits).unwrap();
        let mut edits: UnsavedEdits = serde_json::from_str(&json).unwrap();
        let again = edits.begin(&here, UnsavedEdit::of(&changed).unwrap());
        assert!(again.newer(&changed).is_some());
        let back = edits.open(&here).cloned().unwrap();
        let back = back.follow(&changed, None, true).unwrap();
        assert!(back.newer(&changed).is_some());

        // One that an older version kept does not know what it began with.
        let json = r#"[{"room_id":"!a:x","event_id":"$1","text":"new","original":"old"}]"#;
        let old: UnsavedEdits = serde_json::from_str(json).unwrap();
        let mut old = old.open(&here).cloned().unwrap();
        old.saving("new".into());
        assert_eq!(old.newer(&changed), None);
    }

    #[test]
    fn nothing_stays_of_a_message_that_is_gone() {
        let here = EditPlace::room("!a:x");
        let elsewhere = EditPlace::room("!b:x");
        let mut edits = UnsavedEdits::default();
        for (place, id) in [
            (&here, "1"),
            (&here, "2"),
            (&thread("$t"), "1"),
            (&here, "3"),
            (&elsewhere, "1"),
        ] {
            edits.keep(place, edit(id, "new"));
        }
        let before = edits.clone();
        let mut deleted = message("1", "old");
        deleted.content = EventContent::Redacted { reason: None };
        let there = message("2", "old");
        // The third one is not loaded.
        let loaded = [&deleted, &there];
        let find = |id: &str| {
            let found = loaded.iter().find(|e| e.event_id.as_deref() == Some(id));
            found.copied()
        };
        let gone = edits.gone("!a:x", find, None);
        assert_eq!(gone, ["$1", "$1"]);
        edits.forget_gone("!a:x", &gone);
        assert!(edits.get(&here, "$1").is_none());
        assert!(edits.get(&thread("$t"), "$1").is_none());
        assert!(edits.get(&here, "$2").is_some() && edits.get(&here, "$3").is_some());
        assert!(edits.get(&elsewhere, "$1").is_some());
        assert!(edits.lacks_one_of(&before));
        assert!(!before.lacks_one_of(&edits));

        // Past the retention time, which is not the other room's.
        assert_eq!(edits.gone("!a:x", find, Some(1)), ["$2"]);
        assert!(edits.gone("!a:x", find, None).is_empty());
    }

    #[test]
    fn a_failed_save_goes_after_what_was_typed_since() {
        let here = thread("$t");
        let failed = |mentions| Unsent {
            text: "first".into(),
            mode: edit("1", "first").mode(),
            mentions,
            ..Unsent::default()
        };
        let (al, bo) = (named("@Al", "@al:x"), named("@Bo", "@bo:x"));
        let mut edits = UnsavedEdits::default();
        assert_eq!(edits.put_back(&here, failed(Vec::new())).text, "first");
        edits.keep(
            &here,
            UnsavedEdit {
                mentions: vec![al.clone()],
                original: "changed elsewhere".into(),
                ..edit("1", "second")
            },
        );
        let both = edits.put_back(&here, failed(vec![al.clone(), bo.clone()]));
        assert_eq!(both.text, "second\nfirst");
        assert_eq!(both.mentions, [al, bo]);
        assert_eq!(both.mode, edits.get(&here, "$1").unwrap().mode());
        // Of another message, or the same text again.
        let other = Unsent {
            mode: edit("2", "first").mode(),
            ..failed(Vec::new())
        };
        assert_eq!(edits.put_back(&here, other).text, "first");
        edits.keep(&here, edit("1", "first"));
        assert_eq!(edits.put_back(&here, failed(Vec::new())).text, "first");
    }

    #[test]
    fn the_oldest_edits_go_first() {
        let here = EditPlace::room("!a:x");
        let mut edits = UnsavedEdits::default();
        for n in 0..MAX_EDITS {
            edits.keep(&here, edit(&n.to_string(), "new"));
        }
        edits.keep(&here, edit("0", "newer"));
        edits.keep(&here, edit("last", "new"));
        assert_eq!(edits.kept.len(), MAX_EDITS);
        assert!(edits.get(&here, "$1").is_none());
        assert!(edits.get(&here, "$0").is_some() && edits.get(&here, "$last").is_some());
    }

    #[test]
    fn edits_survive_the_file() {
        let here = EditPlace::room("!a:x");
        let mut edits = UnsavedEdits::default();
        edits.keep(&here, edit("1", "aside"));
        edits.keep(&here, edit("2", "open"));
        edits.keep(
            &thread("$t"),
            UnsavedEdit {
                mentions: vec![named("@Al", "@al:x")],
                ..edit("1", "ask @Al")
            },
        );
        let json = serde_json::to_string(&edits).unwrap();
        let read: UnsavedEdits = serde_json::from_str(&json).unwrap();
        assert_eq!(read, edits);
        assert_eq!(
            read.open(&here).map(|edit| edit.text.as_str()),
            Some("open")
        );
    }
}
