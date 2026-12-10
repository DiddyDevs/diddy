//! Replies, edits, deletions and the thread panel as seen from the
//! workspace, which owns the room composer and the dialogs.

use diddy_core::{EventItem, Outgoing, RoomPermissions, quote_snippet};
use gpui::prelude::*;
use gpui::{AnyElement, Entity, Focusable, Window, div};

use super::Workspace;
use crate::components::{Button, InputEvent, Modal, TextInput, v_flex};
use crate::emoji;
use crate::message_model::{ComposerMode, message_text, outgoing_text, preview_text};
use crate::theme::ActiveTheme as _;
use crate::views::media_message::OpenViewer;
use crate::views::message_actions::{self as bars, MessageIntent};
use crate::views::thread_list::ThreadList;
use crate::views::thread_panel::{ThreadPanel, ThreadPanelEvent};

/// A message the user is about to delete, waiting for confirmation.
pub(super) struct PendingDelete {
    event_id: String,
    /// Shown in the dialog so the user sees what goes.
    preview: String,
    thread_root: Option<String>,
    reason: Entity<TextInput>,
}

#[derive(Default)]
pub(super) struct MessageUi {
    mode: ComposerMode,
    /// The room the mode, thread panel and dialog belong to.
    room: Option<String>,
    thread: Option<Entity<ThreadPanel>>,
    /// Shown in the same place as the thread panel, never along with it.
    pub(super) thread_list: Option<Entity<ThreadList>>,
    delete: Option<PendingDelete>,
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

    /// A dialog or picture covers the room, so keys are not for the composer.
    pub(super) fn overlay_open(&self, cx: &Context<Self>) -> bool {
        self.settings_open
            || self.viewer.is_some()
            || self.profile_card.is_some()
            || self.message_ui.delete.is_some()
            || self.board.is_some()
            || self.autocomplete.is_some()
            || self.membership.dialogs.read(cx).is_open()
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
        self.members = None;
        self.members_room = None;
        self.custom_emoji.clear();
        self.custom_emoji_room = None;
        self.board = None;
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
                        self.begin_edit(&event, window, cx);
                    }
                }
            }
            // With nothing to cancel, Escape marks the room read.
            InputEvent::PressEscape if self.message_ui.mode.is_send() => {
                self.mark_open_room_read(cx)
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
            MessageIntent::Edit(event) => self.begin_edit(event, window, cx),
            MessageIntent::Delete { event, thread_root } => {
                self.ask_delete(event, thread_root.clone(), window, cx)
            }
            MessageIntent::OpenThread { root_event_id } => {
                self.open_thread(root_event_id.clone(), window, cx)
            }
            MessageIntent::OpenProfile(user) => self.open_profile_card(user.clone(), window, cx),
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

    fn begin_edit(&mut self, event: &EventItem, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(mode), Some(text)) = (ComposerMode::edit(event), message_text(event)) else {
            return;
        };
        self.message_ui.mode = mode;
        self.composer
            .update(cx, |input, cx| input.set_value(&text, window, cx));
        self.composer.focus_handle(cx).focus(window, cx);
        cx.notify();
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
            ComposerMode::Edit { original, .. } => Some(original.as_str()),
            ComposerMode::Reply { .. } => None,
        };
        let value = self.composer.read(cx).value().to_owned();
        let Some(text) = outgoing_text(&value, original) else {
            if original.is_some() && !value.trim().is_empty() {
                self.cancel_mode(window, cx);
            }
            return true;
        };
        let body = emoji::replace_shortcodes(&text);
        let core = self.state.read(cx).core().clone();
        let mentions = std::mem::take(&mut self.mentions);
        let markdown = crate::settings::current(cx).markdown_formatting;
        let (request, what) = match mode {
            ComposerMode::Reply { event_id, .. } => (
                core.send_reply(
                    room_id,
                    None,
                    event_id,
                    super::autocomplete::outgoing(body, mentions, markdown),
                ),
                "sending the reply",
            ),
            // No slash commands: an edit does not change what kind of message it is.
            ComposerMode::Edit { event_id, .. } => (
                core.edit_message(
                    room_id,
                    None,
                    event_id,
                    Outgoing {
                        body,
                        mentions,
                        plain: !markdown,
                        ..Outgoing::default()
                    },
                ),
                "editing the message",
            ),
            ComposerMode::Send => return false,
        };
        self.message_ui.mode = ComposerMode::Send;
        self.composer
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.stop_typing(cx);
        self.timeline
            .update(cx, |timeline, cx| timeline.jump_to_latest(cx));
        cx.background_spawn(async move {
            if let Err(err) = request.await {
                tracing::warn!("{what} failed: {err:#}");
            }
        })
        .detach();
        cx.notify();
        true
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
        let reason = cx.new(|cx| TextInput::new(window, cx).placeholder("Reason (optional)"));
        cx.subscribe_in(
            &reason,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter { .. } => this.confirm_delete(window, cx),
                InputEvent::PressEscape => this.close_delete(window, cx),
                _ => {}
            },
        )
        .detach();
        reason.focus_handle(cx).focus(window, cx);
        let preview = preview_text(event)
            .map(|text| quote_snippet(&text, 200))
            .unwrap_or_default();
        self.message_ui.delete = Some(PendingDelete {
            event_id,
            preview,
            thread_root,
            reason,
        });
        cx.notify();
    }

    fn close_delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.message_ui.delete = None;
        self.composer.focus_handle(cx).focus(window, cx);
        cx.notify();
    }

    fn confirm_delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(pending), Some(room_id)) =
            (self.message_ui.delete.take(), self.message_ui.room.clone())
        else {
            return;
        };
        let reason = pending.reason.read(cx).value().trim().to_owned();
        let request = self.state.read(cx).core().redact_message(
            room_id,
            pending.thread_root,
            pending.event_id,
            Some(reason).filter(|reason| !reason.is_empty()),
        );
        cx.background_spawn(async move {
            if let Err(err) = request.await {
                tracing::warn!("deleting the message failed: {err:#}");
            }
        })
        .detach();
        self.close_delete(window, cx);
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
        self.message_ui.thread = None;
        self.message_ui.thread_list = None;
        // There is room for one side panel.
        self.state
            .update(cx, |state, cx| state.set_show_members(false, cx));
        let permissions = RoomPermissions::default();
        let panel =
            cx.new(|cx| ThreadPanel::new(room_id.clone(), root_event_id, permissions, window, cx));
        cx.subscribe_in(&panel, window, |this, _, _: &ThreadPanelEvent, _, cx| {
            this.message_ui.thread = None;
            cx.notify();
        })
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
            |this, _, OpenViewer(media): &OpenViewer, window, cx| {
                this.open_viewer(media.clone(), window, cx)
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
        self.message_ui.thread = Some(panel);
        cx.notify();
    }

    /// The reply/edit chip at the top of the composer card.
    pub(super) fn render_mode_bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let theme = cx.theme().clone();
        let chip = match &self.message_ui.mode {
            ComposerMode::Send => return None,
            ComposerMode::Reply {
                sender,
                sender_id,
                snippet,
                ..
            } => bars::ComposerChip::Reply {
                name: sender.clone(),
                color: theme.user_color(sender_id),
                text: snippet.clone(),
                in_thread: false,
            },
            ComposerMode::Edit { .. } => bars::ComposerChip::Edit,
        };
        let view = cx.weak_entity();
        Some(bars::composer_bar(
            chip,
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

    /// Closes the thread panel or the thread list.
    pub(super) fn close_thread_panel(&mut self, cx: &mut Context<Self>) {
        self.message_ui.thread = None;
        self.message_ui.thread_list = None;
        cx.notify();
    }

    /// The delete confirmation, to be the last child of the workspace.
    pub(super) fn render_delete_dialog(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let pending = self.message_ui.delete.as_ref()?;
        let theme = cx.theme().clone();
        let cancel = Button::new("delete-cancel", "Cancel")
            .ghost()
            .on_click(cx.listener(|this, _, window, cx| this.close_delete(window, cx)));
        let confirm = Button::new("delete-confirm", "Delete")
            .primary()
            .on_click(cx.listener(|this, _, window, cx| this.confirm_delete(window, cx)));
        Some(
            Modal::new("delete-message", "Delete message?")
                .child(
                    v_flex()
                        .gap_2()
                        .child("This removes the message for everyone in the room.")
                        .when(!pending.preview.is_empty(), |el| {
                            el.child(
                                div()
                                    .pl_2()
                                    .border_l_2()
                                    .border_color(theme.border)
                                    .text_color(theme.muted_foreground)
                                    .child(pending.preview.clone()),
                            )
                        })
                        .child(pending.reason.clone()),
                )
                .footer(cancel)
                .footer(confirm)
                .into_any_element(),
        )
    }
}
