use diddy_core::scheduled::{Route, RouteChoice, RouteReason, route_explanation};
use diddy_core::{ScheduleRequest, ScheduledReply};
use gpui::prelude::*;
use gpui::{Entity, Focusable, Pixels, Point, Window};

use super::{Workspace, autocomplete};
use crate::components::ContextMenu;
use crate::components::focus;
use crate::emoji;
use crate::icons::Icon;
use crate::message_model::ComposerMode;
use crate::state::AppState;
use crate::views::send_later::{ScheduledBar, ScheduledBarEvent, SendLaterDialog, SendLaterEvent};

pub(super) struct SendLaterUi {
    /// Where the menu on the send button is open.
    menu: Option<Point<Pixels>>,
    dialog: Option<Entity<SendLaterDialog>>,
    /// "1 scheduled message", above the composer.
    pub(super) bar: Entity<ScheduledBar>,
}

impl SendLaterUi {
    pub(super) fn new(state: Entity<AppState>, cx: &mut Context<Workspace>) -> Self {
        Self {
            menu: None,
            dialog: None,
            bar: cx.new(|cx| ScheduledBar::new(state, cx)),
        }
    }
}

/// The tooltip of the send button.
pub(super) const SEND_TOOLTIP: &str = diddy_i18n::t_mark!("Send (right-click: Send Later…)");

/// What the user is told when a message ended up on this device although the
/// dialog promised the server.
pub(super) fn fallback_notice(reason: RouteReason, max_delay_ms: Option<u64>) -> Option<String> {
    matches!(
        reason,
        RouteReason::TooFarForServer | RouteReason::ServerFailed
    )
    .then(|| {
        let choice = RouteChoice {
            route: Route::Local,
            reason,
            encrypted_ahead: false,
        };
        diddy_i18n::t!(
            "Scheduled on this device. {{explanation}}",
            explanation = route_explanation(choice, max_delay_ms).text
        )
    })
}

/// What the answer to a request to schedule a message is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AfterSchedule {
    /// The user closed the dialog meanwhile: the message is not to go out.
    TakeBack,
    /// The dialog waits for it.
    InDialog,
    /// The room was left, and the dialog with it, which cancels nothing.
    Elsewhere,
}

fn after_schedule(cancelled: bool, shown: bool) -> AfterSchedule {
    match (cancelled, shown) {
        (true, _) => AfterSchedule::TakeBack,
        (false, true) => AfterSchedule::InDialog,
        (false, false) => AfterSchedule::Elsewhere,
    }
}

impl Workspace {
    /// Hooks the bar up to the composer; call once after creating the workspace.
    pub(super) fn init_send_later(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.subscribe_in(
            &self.send_later.bar,
            window,
            |this, _, ScheduledBarEvent::Edit { room_id, draft }, window, cx| {
                // The room may have been left meanwhile.
                this.add_to_draft(room_id, draft.clone().into(), window, cx);
                if this.composer_room() == Some(room_id) {
                    this.composer.focus_handle(cx).focus(window, cx);
                }
            },
        )
        .detach();
        self.sync_send_later(cx);
    }

    /// Keeps the bar on the selected room and drops the dialog of another one.
    pub(super) fn sync_send_later(&mut self, cx: &mut Context<Self>) {
        let selected = self.state.read(cx).selected_room.clone();
        if self.send_later.dialog.is_some()
            && self
                .send_later
                .dialog
                .as_ref()
                .is_some_and(|dialog| Some(dialog.read(cx).room_id()) != selected.as_deref())
        {
            self.send_later.dialog = None;
            cx.notify();
        }
        self.send_later
            .bar
            .update(cx, |bar, cx| bar.set_room(selected, cx));
    }

    /// Right-click on the send button.
    pub(super) fn open_send_menu(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        self.send_later.menu = Some(position);
        cx.notify();
    }

    /// Text can be scheduled; files and the new text of an edited message
    /// cannot.
    fn can_send_later(&self, cx: &Context<Self>) -> bool {
        !self.composer.read(cx).value().trim().is_empty()
            && !self.attachments.read(cx).has_staged()
            && !self.is_editing()
    }

    pub(super) fn render_send_menu(&self, cx: &mut Context<Self>) -> Option<ContextMenu> {
        let position = self.send_later.menu?;
        let view = cx.weak_entity();
        let open = view.clone();
        let menu = ContextMenu::new(position, move |_, cx| {
            view.update(cx, |this, cx| {
                this.send_later.menu = None;
                cx.notify();
            })
            .ok();
        });
        let staged = self.attachments.read(cx).has_staged();
        let menu = menu
            .item_with_icon(
                diddy_i18n::t!("Send Later…"),
                Icon::RecentClock,
                move |_, window, cx| {
                    open.update(cx, |this, cx| this.open_send_later(window, cx))
                        .ok();
                },
            )
            .disabled(!self.can_send_later(cx));
        Some(if staged {
            menu.item(
                diddy_i18n::t!("Attachments cannot be scheduled."),
                None,
                true,
                |_, _, _| {},
            )
        } else {
            menu
        })
    }

    fn open_send_later(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.send_later.menu = None;
        if !self.can_send_later(cx) {
            return;
        }
        let Some(room_id) = self.state.read(cx).selected_room.clone() else {
            return;
        };
        let state = self.state.clone();
        let dialog = cx.new(|cx| SendLaterDialog::new(state, room_id, cx));
        cx.subscribe_in(
            &dialog,
            window,
            |this, dialog, event: &SendLaterEvent, window, cx| match event {
                SendLaterEvent::Schedule {
                    send_at_ms,
                    prefer_local,
                } => this.schedule_composer(dialog, *send_at_ms, *prefer_local, window, cx),
                SendLaterEvent::Cancel => {
                    this.send_later.dialog = None;
                    focus::offer(&this.composer.focus_handle(cx), window, cx);
                    cx.notify();
                }
            },
        )
        .detach();
        self.send_later.dialog = Some(dialog);
        cx.notify();
    }

    /// Schedules what the composer holds, as an answer to the message being
    /// replied to, and takes it out of the room's composer once the core has
    /// it.
    fn schedule_composer(
        &mut self,
        dialog: &Entity<SendLaterDialog>,
        send_at_ms: u64,
        prefer_local: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(room_id) = self.composer_room().map(str::to_owned) else {
            return;
        };
        let written = self.composer_draft(cx);
        let typed = written.text.trim().to_owned();
        let body = emoji::replace_shortcodes(&typed, &self.mentions);
        if body.is_empty() || self.attachments.read(cx).has_staged() || self.is_editing() {
            dialog.update(cx, |dialog, cx| {
                dialog.finish(
                    Some(diddy_i18n::t!("There is no text to schedule.").to_owned()),
                    cx,
                )
            });
            return;
        }
        if matches!(self.message_ui.mode, ComposerMode::ReplyPrivately(_)) {
            dialog.update(cx, |dialog, cx| {
                let error = diddy_i18n::t!("A private reply cannot be scheduled.");
                dialog.finish(Some(error.to_owned()), cx)
            });
            return;
        }
        let reply = match &self.message_ui.mode {
            ComposerMode::Reply {
                event_id,
                sender,
                sender_id,
                snippet,
            } => Some(ScheduledReply {
                event_id: event_id.clone(),
                sender_id: sender_id.clone(),
                sender: sender.clone(),
                snippet: snippet.clone(),
                thread_root: None,
            }),
            _ => None,
        };
        let markdown = crate::settings::get(cx).markdown_formatting;
        let request = self
            .state
            .read(cx)
            .core()
            .schedule_message(ScheduleRequest {
                room_id: room_id.clone(),
                message: autocomplete::outgoing(body, self.mentions.clone(), markdown),
                composer_text: typed,
                reply,
                send_at_ms,
                prefer_local,
            });
        let dialog = dialog.clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = request.await;
            this.update_in(cx, |this, window, cx| {
                let shown = this.send_later.dialog.as_ref() == Some(&dialog);
                match (after_schedule(dialog.read(cx).cancelled(), shown), result) {
                    (AfterSchedule::TakeBack, Ok(outcome)) => this.take_back(outcome.key, cx),
                    (AfterSchedule::TakeBack, Err(_)) => {}
                    (_, Ok(outcome)) => {
                        this.forget_sent(&room_id, &written, window, cx);
                        if shown {
                            this.send_later.dialog = None;
                            focus::offer(&this.composer.focus_handle(cx), window, cx);
                        }
                        this.send_later.bar.update(cx, |bar, cx| bar.refresh(cx));
                        this.notice = fallback_notice(outcome.reason, None).map(Into::into);
                        cx.notify();
                    }
                    (AfterSchedule::InDialog, Err(err)) => {
                        dialog.update(cx, |dialog, cx| dialog.finish(Some(format!("{err:#}")), cx))
                    }
                    (AfterSchedule::Elsewhere, Err(err)) => this.set_notice(
                        diddy_i18n::t!(
                            "The message was not scheduled: {{error}}",
                            error = format!("{err:#}")
                        ),
                        false,
                        cx,
                    ),
                }
            })
            .ok();
        })
        .detach();
    }

    /// Cancels a message that was scheduled after the user had closed the
    /// dialog. Its text still stands where it was written.
    fn take_back(&mut self, key: String, cx: &mut Context<Self>) {
        let request = self.state.read(cx).core().cancel_scheduled(key);
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| {
                if let Err(err) = result {
                    this.set_notice(
                        diddy_i18n::t!(
                            "The message is still scheduled: {{error}}",
                            error = format!("{err:#}")
                        ),
                        false,
                        cx,
                    );
                }
                this.send_later.bar.update(cx, |bar, cx| bar.refresh(cx));
            })
            .ok();
        })
        .detach();
    }

    /// The dialog, which fills the whole workspace.
    pub(super) fn send_later_dialog(&self) -> Option<Entity<SendLaterDialog>> {
        self.send_later.dialog.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_closing_the_dialog_takes_the_message_back() {
        assert_eq!(after_schedule(false, true), AfterSchedule::InDialog);
        assert_eq!(after_schedule(true, false), AfterSchedule::TakeBack);
        // A new dialog may be open by then.
        assert_eq!(after_schedule(true, true), AfterSchedule::TakeBack);
        assert_eq!(after_schedule(false, false), AfterSchedule::Elsewhere);
    }
}
