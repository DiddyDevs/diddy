//! The editor of a message outlives the visit to its room: what was typed is kept (see
//! [`crate::unsaved_edit_model`]), and the editor opens again with the room.

use diddy_core::EventItem;
use gpui::{AnyElement, App, ClickEvent, Context, EntityId, Window};

use super::edit_save::{Completion, Submission};
use super::{InlineEdit, TimelineView, event_of};
use crate::message_model::edit_failed_text;
use crate::unsaved_edit_model::{EditPlace, UnsavedEdit};
use crate::unsent_model::{Place, Unsent};
use crate::views::newer_text::newer_text;

#[cfg(test)]
mod spec;

/// What a save that went through does to the editor its message has by now. `ended`: nothing was
/// typed since. `kept`: something was, and it waits to be saved.
fn after_save(completion: Completion, ended: bool, kept: bool) -> Completion {
    match completion {
        _ if ended => Completion::Close,
        // The room was left meanwhile, so this is another editor with the same text.
        Completion::Ignore if kept => Completion::Keep,
        completion => completion,
    }
}

impl InlineEdit {
    fn unsaved(&self, cx: &App) -> UnsavedEdit {
        let (text, mentions) = self.field.read(cx).written(cx);
        UnsavedEdit {
            event_id: self.event_id.clone(),
            text,
            mentions,
            original: self.original.clone(),
            named: self.named.clone(),
            seen: self.seen.clone(),
        }
    }

    /// What is typed is a change of what `now` is one of.
    fn follow(&mut self, now: UnsavedEdit) {
        self.original = now.original;
        self.named = now.named;
        self.seen = now.seen;
    }
}

impl TimelineView {
    /// Keeps what is typed in the editor, if one is open.
    pub(super) fn keep_edit(&self, cx: &mut Context<Self>) {
        if let (Some(room_id), Some(edit)) = (&self.room_id, &self.editing) {
            let (place, edit) = (EditPlace::room(room_id), edit.unsaved(cx));
            self.edits.update(cx, |edits, cx| {
                edits.keep(&place, edit);
                cx.notify();
            });
        }
    }

    pub(super) fn forget_edit(&self, event_id: &str, cx: &mut Context<Self>) {
        if let Some(room_id) = &self.room_id {
            let place = EditPlace::room(room_id);
            self.edits.update(cx, |edits, cx| {
                edits.forget(&place, event_id);
                cx.notify();
            });
        }
    }

    /// Opens the editor the room was left with. It does not take the keyboard, which would come up
    /// on a phone.
    pub(super) fn return_to_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(room_id) = self.room_id.clone() else {
            return;
        };
        let place = EditPlace::room(&room_id);
        let Some(edit) = self.edits.read(cx).open(&place).cloned() else {
            return;
        };
        self.open_editor(room_id, edit, window, cx);
        if let Some(edit) = &mut self.editing {
            edit.returned = Some(edit.field.read(cx).revision(cx));
        }
        // The message may be there already, from the last visit.
        self.follow_edited(cx);
        self.remeasure_edited(cx);
    }

    /// Follows the messages with unsaved edits: the one in the editor, and those set aside.
    pub(super) fn follow_edited(&mut self, cx: &mut Context<Self>) {
        self.follow_open_edit(cx);
        let Some(room_id) = &self.room_id else {
            return;
        };
        let message = |event_id: &str| event_of(&self.items, &self.index, event_id);
        let edits = self.edits.read(cx);
        let gone = edits.gone(room_id, message, self.filter.expired_before_ms);
        if !gone.is_empty() {
            self.edits.update(cx, |edits, cx| {
                edits.forget_gone(room_id, &gone);
                cx.notify();
            });
        }
    }

    /// See [`UnsavedEdit::follow`].
    fn follow_open_edit(&mut self, cx: &mut Context<Self>) {
        let Some(edit) = &self.editing else {
            return;
        };
        let Some(event) = event_of(&self.items, &self.index, &edit.event_id) else {
            return;
        };
        let untouched = !edit.saving && edit.returned == Some(edit.field.read(cx).revision(cx));
        let typed = edit.unsaved(cx);
        let Some(now) = typed.follow(event, self.filter.expired_before_ms, untouched) else {
            self.cancel_edit(cx);
            return;
        };
        if let Some(edit) = &mut self.editing {
            edit.follow(now);
        }
    }

    /// Says over the text in the editor that `event`, its message, was changed elsewhere. Not
    /// during a save, which decides that.
    pub(super) fn newer_text(
        &self,
        edit: &InlineEdit,
        event: &EventItem,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if edit.saving {
            return None;
        }
        let now = edit.unsaved(cx).newer(event)?;
        let text = now.text.clone();
        let take = cx.listener(move |this, _: &ClickEvent, window, cx| {
            this.take_newer(now.clone(), window, cx);
        });
        Some(newer_text(text, take, cx))
    }

    /// Goes on with the text that the message got elsewhere.
    fn take_newer(&mut self, now: UnsavedEdit, window: &mut Window, cx: &mut Context<Self>) {
        let edit = self.editing.as_mut();
        let Some(edit) = edit.filter(|edit| edit.event_id == now.event_id) else {
            return;
        };
        edit.field.update(cx, |field, cx| {
            field.replace(&now.text, &now.mentions, window, cx);
        });
        edit.follow(now);
        self.keep_edit(cx);
        self.remeasure_edited(cx);
    }

    /// The answer to saving `sent`. The user may be in another room by now, or back from there.
    pub(super) fn edit_answered(
        &mut self,
        place: &EditPlace,
        sent: UnsavedEdit,
        submitted: Submission<EntityId>,
        result: anyhow::Result<()>,
        cx: &mut Context<Self>,
    ) {
        let completion = match &self.editing {
            Some(edit) => {
                let current = Submission {
                    field: edit.field.entity_id(),
                    revision: edit.field.read(cx).revision(cx),
                };
                submitted.complete(current, result.is_ok())
            }
            None => Completion::Ignore,
        };
        match result {
            Ok(()) => self.edit_saved(place, sent, completion, cx),
            Err(err) => {
                tracing::warn!("editing the message failed: {err:#}");
                self.edit_not_saved(place, &sent, completion, format!("{err:#}"), cx);
            }
        }
    }

    fn edit_saved(
        &mut self,
        place: &EditPlace,
        sent: UnsavedEdit,
        completion: Completion,
        cx: &mut Context<Self>,
    ) {
        let (ended, kept) = self.edits.update(cx, |edits, cx| {
            cx.notify();
            let ended = edits.saved(place, &sent);
            (ended, edits.get(place, &sent.event_id).is_some())
        });
        if !self.edits_message(place, &sent.event_id) {
            return;
        }
        match after_save(completion, ended, kept) {
            Completion::Close => self.cancel_edit(cx),
            Completion::Keep => {
                if let Some(edit) = &mut self.editing {
                    // A later save may now revert to the pre-save text.
                    edit.original = sent.text;
                    edit.named = sent.mentions;
                    // Another editor may be waiting for its own save.
                    edit.saving &= completion == Completion::Ignore;
                }
                self.keep_edit(cx);
                self.remeasure_edited(cx);
            }
            Completion::Ignore | Completion::ShowError => {}
        }
    }

    fn edit_not_saved(
        &mut self,
        place: &EditPlace,
        sent: &UnsavedEdit,
        completion: Completion,
        error: String,
        cx: &mut Context<Self>,
    ) {
        if completion == Completion::Ignore {
            let edits = self.edits.read(cx);
            let kept = edits.get(place, &sent.event_id);
            if kept.is_none_or(|kept| kept.text != sent.text) {
                // Cancelled, or changed since.
                return;
            }
        }
        if !self.edits_message(place, &sent.event_id) {
            // It waits for the user to come back.
            let message = Unsent {
                mode: sent.mode(),
                error,
                ..Unsent::default()
            };
            let place = Place::new(&place.room_id, None, cx);
            self.state
                .update(cx, |state, cx| state.tell_not_sent(&place, &message, cx));
            return;
        }
        let Some(edit) = &mut self.editing else {
            return;
        };
        if completion == Completion::Ignore && edit.saving {
            // The answer to its own save comes yet.
            return;
        }
        edit.saving = false;
        if completion != Completion::Keep {
            edit.error = Some(edit_failed_text(&error).into());
        }
        self.follow_edited(cx);
        self.remeasure_edited(cx);
    }

    /// Whether the editor is open for this message.
    fn edits_message(&self, place: &EditPlace, event_id: &str) -> bool {
        let edit = self.editing.as_ref();
        self.is_current(&place.room_id) && edit.is_some_and(|edit| edit.event_id == event_id)
    }
}
