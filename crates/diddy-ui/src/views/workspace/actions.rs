//! Replies, edits, deletions and the thread panel as seen from the
//! workspace, which owns the room composer and the dialogs.

use diddy_core::{EventItem, RoomPermissions};
use gpui::prelude::*;
use gpui::{AnyElement, Entity, Focusable, FontWeight, Window, div};

use super::Workspace;
use super::autocomplete::{Completes, Completion};
use crate::components::{Alert, Button, InputEvent, TextInput, any_menu_open, focus, v_flex};
use crate::emoji;
use crate::failed_action::FailedAction;
use crate::message_model::{ComposerMode, edit_failed_text, edit_outgoing, outgoing_text};
use crate::native::FieldKind;
use crate::rail::RailSelection;
use crate::theme::ActiveTheme as _;
use crate::unsent_model::Unsent;
use crate::views::attachments::held_bytes;
use crate::views::media_message::OpenViewer;
use crate::views::message_actions::{self as bars, MessageIntent};
use crate::views::message_dialogs::{
    DELETE_FAILED, DELETE_TITLE, DELETE_WARNING, delete_button_label,
};
use crate::views::thread_list::ThreadList;
use crate::views::thread_panel::{ThreadPanel, ThreadPanelEvent};
use crate::views::timeline::sender;

/// A message the user is about to delete, waiting for confirmation.
pub(super) struct PendingDelete {
    event_id: String,
    thread_root: Option<String>,
    reason: Entity<TextInput>,
    /// The request is in flight: the button says "Deleting...".
    deleting: bool,
    /// The last attempt failed; the dialog stays open to try again.
    failed: bool,
}

#[derive(Default)]
pub(super) struct MessageUi {
    pub(super) mode: ComposerMode,
    /// The room the mode, thread panel and dialog belong to.
    pub(super) room: Option<String>,
    pub(super) thread: Option<Entity<ThreadPanel>>,
    /// Shown in the same place as the thread panel, never along with it.
    pub(super) thread_list: Option<Entity<ThreadList>>,
    delete: Option<PendingDelete>,
    pub(super) report: Option<super::report_source::PendingReport>,
    pub(super) source: Option<super::report_source::SourceView>,
}

impl Workspace {
    /// The room the composer's text belongs to.
    pub(super) fn composer_room(&self) -> Option<&str> {
        self.message_ui.room.as_deref()
    }

    pub(super) fn composer_mode(&self) -> &ComposerMode {
        &self.message_ui.mode
    }

    pub(super) fn set_composer_mode(&mut self, mode: ComposerMode) {
        self.message_ui.mode = mode;
    }

    /// Something lies over the room, so keys are not for the composer.
    /// Dialogs, viewers and menus tell this themselves, so only what is none
    /// of them has to be named here.
    pub(super) fn covered(&self, window: &Window, cx: &Context<Self>) -> bool {
        focus::in_dialog(window)
            || any_menu_open()
            || self.settings_open
            || self.profile_card.is_some()
            || self.board.is_some()
            || self.completion.menu.is_some()
            || self.quick_search.is_some()
            || self.pins.is_open()
            || self.state.read(cx).page.is_some()
    }

    /// Drops reply/edit state, the thread panel and dialogs of another room.
    pub(super) fn sync_message_room(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let selected = self.state.read(cx).selected_room.clone();
        if self.message_ui.room == selected {
            return;
        }
        // What was typed in the old room stays there as its draft.
        self.sync_draft(cx);
        // What was offered for the old room: its members and sticker packs.
        self.close_autocomplete(cx);
        self.completion = Completion::default();
        self.sticker_packs_cache = None;
        self.board = None;
        // What a command did or why a message failed is about the old room.
        self.notice = None;
        self.voice_failure = None;
        self.dismiss_thread(cx);
        self.message_ui = MessageUi {
            room: selected.clone(),
            ..MessageUi::default()
        };
        // The new room's draft (an edit's text never is one, so it does not
        // end up as a new message in another room).
        self.restore_draft(selected.as_deref(), window, cx);
        cx.notify();
    }

    pub(super) fn on_composer_key(
        &mut self,
        event: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            InputEvent::PressUp => {
                if self.message_ui.mode.is_send() && self.composer.read(cx).value().is_empty() {
                    let last = self.timeline.read(cx).last_own_editable();
                    if let Some(event) = last {
                        self.timeline
                            .update(cx, |timeline, cx| timeline.begin_edit(&event, window, cx));
                    }
                }
            }
            // With nothing to cancel, Escape marks the room read.
            InputEvent::PressEscape if self.message_ui.mode.is_send() => {
                self.mark_open_room_read(window, cx)
            }
            InputEvent::PressEscape => self.cancel_mode(window, cx),
            _ => {}
        }
    }

    pub(super) fn on_intent(
        &mut self,
        intent: &MessageIntent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match intent {
            MessageIntent::Reply(event) => self.begin_reply(event, window, cx),
            MessageIntent::ReplyPrivately {
                event,
                room_id,
                via,
            } => self.reply_privately(event, room_id, via, window, cx),
            MessageIntent::OpenElsewhere { room_id, event_id } => {
                let listed = (self.state.read(cx).rooms.iter()).any(|room| &room.id == room_id);
                if listed {
                    self.state.update(cx, |state, cx| {
                        state.open_event(room_id.clone(), event_id.clone(), cx)
                    });
                } else {
                    let text = diddy_i18n::t!("Original message not available");
                    self.set_notice(text.to_owned(), false, cx);
                }
            }
            MessageIntent::Delete { event, thread_root } => {
                self.ask_delete(event, thread_root.clone(), window, cx)
            }
            MessageIntent::OpenThread { root_event_id } => {
                self.open_thread(root_event_id.clone(), window, cx)
            }
            MessageIntent::OpenProfile(user) => self.open_profile_card(user.clone(), window, cx),
            MessageIntent::OpenRoom(room) => self.open_linked_room(room, window, cx),
            MessageIntent::InviteToRoom(room_id) => {
                let room_id = room_id.clone();
                self.membership
                    .dialogs
                    .update(cx, |dialogs, cx| dialogs.open_invite(room_id, window, cx));
            }
            MessageIntent::ViewSource {
                event_id,
                thread_root,
            } => self.open_source(event_id.clone(), thread_root.clone(), window, cx),
            MessageIntent::Report { event_id } => self.ask_report(event_id.clone(), window, cx),
            MessageIntent::ToggleSaved { room_id, event_id } => {
                let workspace = cx.weak_entity();
                crate::saved_store::store(cx).update(cx, |store, cx| {
                    store.toggle(
                        room_id.clone(),
                        event_id.clone(),
                        move |text, cx| {
                            workspace
                                .update(cx, |this, cx| {
                                    this.notice = Some(text.into());
                                    cx.notify();
                                })
                                .ok();
                        },
                        cx,
                    )
                });
            }
            MessageIntent::ViewReaders(users) => self.open_readers(users.clone(), cx),
        }
    }

    fn begin_reply(&mut self, event: &EventItem, window: &mut Window, cx: &mut Context<Self>) {
        let Some(mode) = ComposerMode::reply_to(event) else {
            return;
        };
        // A half-written edit must not leak into the reply.
        if matches!(self.message_ui.mode, ComposerMode::Edit { .. }) {
            self.composer
                .update(cx, |input, cx| input.set_value("", window, cx));
        }
        self.message_ui.mode = mode;
        self.composer.focus_handle(cx).focus(window, cx);
        cx.notify();
    }

    /// Opens the direct chat with the sender of `event`, creating it if need
    /// be, with the message quoted above its composer.
    fn reply_privately(
        &mut self,
        event: &EventItem,
        room_id: &str,
        via: &[String],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(quote) = ComposerMode::private_quote(event, room_id, via) else {
            return;
        };
        let ticket = self.state.update(cx, |state, _| state.ask_for_room());
        let start = self.state.read(cx).core().start_dm(quote.sender_id.clone());
        cx.spawn_in(window, async move |this, cx| {
            let dm = start.await;
            this.update_in(cx, |this, window, cx| match dm {
                Ok(dm) => {
                    if !this.state.read(cx).is_still_asked(ticket) {
                        return;
                    }
                    this.quote_in_draft(&dm, quote, window, cx);
                    this.state.update(cx, |state, cx| {
                        state.show_asked_room(ticket, RailSelection::Home, dm, cx)
                    });
                    this.composer.focus_handle(cx).focus(window, cx);
                }
                Err(err) => FailedAction::OpenChat.tell(&err, cx),
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn cancel_mode(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mode = std::mem::take(&mut self.message_ui.mode);
        if mode.is_send() {
            return;
        }
        if matches!(mode, ComposerMode::Edit { .. }) {
            self.composer
                .update(cx, |input, cx| input.set_value("", window, cx));
        }
        cx.notify();
    }

    /// Whether the composer holds the new text of an existing message.
    pub(super) fn is_editing(&self) -> bool {
        matches!(self.message_ui.mode, ComposerMode::Edit { .. })
    }

    /// Ends reply mode and returns the message that was being answered, for a
    /// send that does not go through [`Workspace::send_in_mode`].
    pub(super) fn take_reply_target(&mut self) -> Option<String> {
        let ComposerMode::Reply { event_id, .. } = &self.message_ui.mode else {
            return None;
        };
        let event_id = event_id.clone();
        self.message_ui.mode = ComposerMode::Send;
        Some(event_id)
    }

    /// Sends in reply or edit mode. Returns `false` in plain mode, where the
    /// caller sends an ordinary message.
    pub(super) fn send_in_mode(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(room_id) = self.message_ui.room.clone() else {
            return false;
        };
        let mode = self.message_ui.mode.clone();
        let original = match &mode {
            ComposerMode::Send => return false,
            ComposerMode::Edit {
                original, named, ..
            } => Some((original.as_str(), named.as_slice())),
            ComposerMode::Reply { .. } | ComposerMode::ReplyPrivately(_) => None,
        };
        let written = self.written(cx);
        let Some(text) = outgoing_text(&written.text, &written.mentions, original) else {
            if original.is_some() && !written.text.trim().is_empty() {
                self.cancel_mode(window, cx);
            }
            return true;
        };
        let body = emoji::replace_shortcodes(&text, &written.mentions, emoji::tone(cx));
        let core = self.state.read(cx).core().clone();
        let mentions = written.mentions.clone();
        let markdown = crate::settings::get(cx).markdown_formatting;
        match mode {
            ComposerMode::Reply { event_id, .. } => {
                let request = core.send_reply(
                    room_id.clone(),
                    None,
                    event_id,
                    super::autocomplete::outgoing(body, mentions, markdown),
                );
                self.send_written(&room_id, written, request, window, cx);
            }
            ComposerMode::ReplyPrivately(quote) => {
                let mut message = super::autocomplete::outgoing(body, mentions, markdown);
                message.quote = Some(quote);
                let request = core.send_message(room_id.clone(), message);
                self.send_written(&room_id, written, request, window, cx);
            }
            // No slash commands: an edit does not change what kind of message it is.
            ComposerMode::Edit {
                event_id,
                original,
                named,
                seen,
            } => {
                let request = core.edit_message(
                    room_id.clone(),
                    None,
                    event_id.clone(),
                    edit_outgoing(body, mentions.clone(), markdown),
                );
                let mode = ComposerMode::Edit {
                    event_id,
                    original,
                    named,
                    seen,
                };
                self.clear_mentions();
                cx.spawn_in(window, async move |this, cx| {
                    let Err(err) = request.await else {
                        return;
                    };
                    tracing::warn!("editing the message failed: {err:#}");
                    this.update_in(cx, |this, window, cx| {
                        this.edit_failed(&room_id, mode, written.text, mentions, &err, window, cx)
                    })
                    .ok();
                })
                .detach();
                self.message_ui.mode = ComposerMode::Send;
                self.composer
                    .update(cx, |input, cx| input.set_value("", window, cx));
                self.stop_typing(cx);
                cx.notify();
            }
            ComposerMode::Send => return false,
        }
        true
    }

    /// A failed edit comes back into the composer with its error, unless the
    /// composer is busy with something else (or another room) by now: then
    /// only the error shows.
    #[allow(clippy::too_many_arguments)]
    fn edit_failed(
        &mut self,
        room_id: &str,
        mode: ComposerMode,
        text: String,
        mentions: Vec<diddy_core::Mention>,
        err: &anyhow::Error,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let idle = self.message_ui.mode.is_send()
            && self.message_ui.room.as_deref() == Some(room_id)
            && self.composer.read(cx).value().is_empty();
        if idle {
            self.message_ui.mode = mode;
            self.composer
                .update(cx, |input, cx| input.set_value(&text, window, cx));
            self.mentions = mentions;
        }
        self.notice = Some(edit_failed_text(&format!("{err:#}")).into());
        cx.notify();
    }

    fn ask_delete(
        &mut self,
        event: &EventItem,
        thread_root: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(event_id) = event.event_id.clone() else {
            return;
        };
        let reason = cx.new(|cx| TextInput::new(window, cx).kind(FieldKind::Prose));
        cx.subscribe_in(
            &reason,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter { .. } => this.confirm_delete(cx),
                InputEvent::PressEscape => this.close_delete(window, cx),
                _ => {}
            },
        )
        .detach();
        reason.focus_handle(cx).focus(window, cx);
        self.message_ui.delete = Some(PendingDelete {
            event_id,
            thread_root,
            reason,
            deleting: false,
            failed: false,
        });
        cx.notify();
    }

    fn close_delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.message_ui.delete = None;
        focus::offer(&self.composer.focus_handle(cx), window, cx);
        cx.notify();
    }

    fn confirm_delete(&mut self, cx: &mut Context<Self>) {
        let Some(room_id) = self.message_ui.room.clone() else {
            return;
        };
        let Some(pending) = self.message_ui.delete.as_mut() else {
            return;
        };
        // A second press while the request is in flight does nothing.
        if pending.deleting {
            return;
        }
        let dialog = pending.reason.entity_id();
        pending.deleting = true;
        pending.failed = false;
        let reason = pending.reason.read(cx).value().trim().to_owned();
        let request = self.state.read(cx).core().redact_message(
            room_id,
            pending.thread_root.clone(),
            pending.event_id.clone(),
            Some(reason).filter(|reason| !reason.is_empty()),
        );
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = request.await;
            if let Err(err) = &result {
                tracing::warn!("deleting the message failed: {err:#}");
            }
            this.update(cx, |this, cx| {
                this.finish_delete(dialog, result.is_ok(), cx)
            })
            .ok();
        })
        .detach();
    }

    /// Closes the dialog after a successful delete, or shows the error in it.
    fn finish_delete(&mut self, dialog: gpui::EntityId, deleted: bool, cx: &mut Context<Self>) {
        if !same_dialog(
            self.message_ui
                .delete
                .as_ref()
                .map(|pending| pending.reason.entity_id()),
            dialog,
        ) {
            return;
        }
        if deleted {
            self.message_ui.delete = None;
        } else if let Some(pending) = self.message_ui.delete.as_mut() {
            pending.deleting = false;
            pending.failed = true;
        }
        cx.notify();
    }

    pub(super) fn open_thread(
        &mut self,
        root_event_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(room_id) = self.message_ui.room.clone() else {
            return;
        };
        if let Some(panel) = &self.message_ui.thread
            && panel.read(cx).root_event_id() == root_event_id
            && panel.read(cx).room_id() == room_id
        {
            panel.update(cx, |panel, cx| panel.focus_composer(window, cx));
            return;
        }
        // Drop the old panel first: it closes its thread on drop.
        self.dismiss_thread(cx);
        let mut left = self
            .drafts
            .thread(&room_id, &root_event_id)
            .cloned()
            .map(Unsent::from)
            .unwrap_or_default();
        left.files = self
            .thread_files
            .enter(&thread_key(&room_id, &root_event_id))
            .files;
        // On a phone the thread lies over the list and goes back to it.
        if !self.state.read(cx).phone {
            self.message_ui.thread_list = None;
        }
        // There is room for one side panel.
        self.state
            .update(cx, |state, cx| state.set_show_members(false, cx));
        let permissions = RoomPermissions::default();
        let (room, edits) = (room_id.clone(), self.edits.clone());
        let panel =
            cx.new(|cx| ThreadPanel::new(room, root_event_id, permissions, edits, window, cx));
        cx.subscribe_in(
            &panel,
            window,
            |this, panel, event: &ThreadPanelEvent, window, cx| match event {
                ThreadPanelEvent::Close => {
                    this.dismiss_thread(cx);
                    this.sync_member_panel(window, cx);
                    cx.notify();
                }
                // Not of a panel that was closed and is not gone yet: another
                // one may have the thread by now.
                ThreadPanelEvent::DraftChanged => {
                    if this.message_ui.thread.as_ref() == Some(panel) {
                        this.keep_thread_draft(panel, cx);
                    }
                }
            },
        )
        .detach();
        cx.subscribe_in(
            &panel,
            window,
            |this, _, intent: &MessageIntent, window, cx| this.on_intent(intent, window, cx),
        )
        .detach();
        cx.subscribe_in(
            &panel,
            window,
            |this, panel, OpenViewer(media): &OpenViewer, window, cx| {
                let source = crate::views::image_viewer::ViewerSource::Thread(panel.clone());
                this.open_viewer(media.clone(), source, window, cx)
            },
        )
        .detach();
        let request = self.state.read(cx).core().room_permissions(room_id);
        let weak = panel.downgrade();
        cx.spawn(async move |_, cx| {
            if let Ok(permissions) = request.await {
                weak.update(cx, |panel, cx| panel.set_permissions(permissions, cx))
                    .ok();
            }
        })
        .detach();
        panel.update(cx, |panel, cx| panel.restore(left, window, cx));
        self.message_ui.thread = Some(panel);
        self.tell_writable(cx);
        cx.notify();
    }

    /// The reply/edit chip at the top of the composer card.
    pub(super) fn render_mode_bar(
        &self,
        on_glass: bool,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let theme = cx.theme().clone();
        let senders = self.timeline.read(cx).senders().clone();
        let chip = match &self.message_ui.mode {
            ComposerMode::Send => return None,
            ComposerMode::Reply {
                sender,
                sender_id,
                snippet,
                ..
            } => bars::ComposerChip::Reply {
                name: sender.clone(),
                // Same rule as the names in the timeline, as in the previous
                // client's `RoomInput`.
                color: sender::name_colour(sender_id, &senders, cx, &theme)
                    .unwrap_or(theme.foreground),
                text: snippet.clone(),
                in_thread: false,
            },
            ComposerMode::ReplyPrivately(quote) => {
                let room = (self.state.read(cx).mentioned_room(&quote.room_id))
                    .map(|room| room.name.clone());
                bars::ComposerChip::Reply {
                    name: match room {
                        Some(room) => format!("{} · {room}", quote.sender),
                        None => quote.sender.clone(),
                    },
                    color: sender::name_colour(&quote.sender_id, &senders, cx, &theme)
                        .unwrap_or(theme.foreground),
                    text: quote.snippet.clone(),
                    in_thread: false,
                }
            }
            ComposerMode::Edit { .. } => bars::ComposerChip::Edit,
        };
        let view = cx.weak_entity();
        Some(bars::composer_bar(
            chip,
            on_glass,
            move |window, cx| {
                view.update(cx, |this, cx| this.cancel_mode(window, cx))
                    .ok();
            },
            &theme,
        ))
    }

    pub(super) fn thread_panel(&self) -> Option<Entity<ThreadPanel>> {
        self.message_ui.thread.clone()
    }

    pub(super) fn dismiss_thread(&mut self, cx: &mut Context<Self>) {
        let Some(panel) = self.message_ui.thread.take() else {
            return;
        };
        panel.update(cx, ThreadPanel::dismiss_selection);
        // What was written in it stays for when the thread opens again.
        panel.update(cx, |panel, cx| panel.keep_edit(cx));
        self.keep_thread_draft(&panel, cx);
        let files = panel.update(cx, |panel, cx| panel.take_files(cx));
        let held = files.iter().map(|file| held_bytes(&file.source)).sum();
        // The panel's room: another one may be selected by now.
        let thread = panel.read(cx);
        let key = thread_key(thread.room_id(), thread.root_event_id());
        self.thread_files.leave(&key, files, held);
    }

    /// Closes the thread panel or the thread list.
    pub(super) fn close_thread_panel(&mut self, cx: &mut Context<Self>) {
        self.dismiss_thread(cx);
        self.message_ui.thread_list = None;
        cx.notify();
    }

    /// The delete confirmation, to be the last child of the workspace.
    pub(super) fn render_delete_dialog(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let pending = self.message_ui.delete.as_ref()?;
        let theme = cx.theme().clone();
        let cancel = Button::new("delete-cancel", diddy_i18n::t!("Cancel"))
            .secondary()
            .on_click(cx.listener(|this, _, window, cx| this.close_delete(window, cx)));
        let confirm = Button::new("delete-confirm", delete_button_label(pending.deleting))
            .danger()
            .loading(pending.deleting)
            .on_click(cx.listener(|this, _, _, cx| this.confirm_delete(cx)));
        Some(
            Alert::new("delete-message", diddy_i18n::text(DELETE_TITLE))
                .text(diddy_i18n::text(DELETE_WARNING))
                .child(
                    v_flex()
                        .gap_2()
                        .child(
                            div()
                                .font_weight(FontWeight::MEDIUM)
                                .child(diddy_i18n::t!("Reason (optional)")),
                        )
                        .child(pending.reason.clone())
                        .when(pending.failed, |el| {
                            el.child(
                                div()
                                    .text_color(theme.danger)
                                    .child(diddy_i18n::text(DELETE_FAILED)),
                            )
                        }),
                )
                .button(confirm)
                .button(cancel)
                .into_any_element(),
        )
    }
}

/// Where the files of a thread wait; neither ID can hold a space.
fn thread_key(room_id: &str, root_event_id: &str) -> String {
    format!("{room_id} {root_event_id}")
}

/// A replacement dialog can refer to the very same message.
pub(super) fn same_dialog<T: Eq>(open: Option<T>, submitted: T) -> bool {
    open == Some(submitted)
}

#[test]
fn closing_and_reopening_discards_the_old_result() {
    assert!(!same_dialog(Some(2), 1));
    assert!(!same_dialog(None, 1));
    assert!(same_dialog(Some(1), 1));
}
