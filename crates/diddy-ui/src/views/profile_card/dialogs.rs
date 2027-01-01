//! What the card asks before it acts (kick or ban with a reason, power
//! changes that cannot be undone, the room to invite to) and the notices at
//! its bottom (blocked, banned, kicked, invited).

use std::ops::Range;
use std::time::Duration;

use diddy_core::PowerChange;
use diddy_core::member_moderation::{button_label, confirm_text, confirm_title, reason_of};
use diddy_core::moderation::ModerationAction;
use diddy_core::slash_commands::Targets;
use gpui::prelude::*;
use gpui::{
    AnyElement, App, Entity, Focusable, FontWeight, Pixels, ScrollStrategy, SharedString, Size,
    UniformListScrollHandle, Window, anchored, deferred, div, point, px, uniform_list,
};

use super::{ProfileCard, ProfileCardEvent};
use crate::components::{
    Avatar, Button, InputEvent, Modal, SegmentedControl, Spinner, TextInput, focus, h_flex, v_flex,
};
use crate::native::FieldKind;
use crate::profile_card_model::{
    AwaitedChange, DeletePast, InviteLoad, InviteRoom, Listing, deletion_title, first_match,
    invite_candidates, matching, step_highlight,
};
use crate::state::AppState;
use crate::theme::{ActiveTheme as _, Theme, font_size, fs, radius};
use crate::timeline_model::{local_clock_label, local_day_label};

/// Height of the list of "Invite to Room". It stays while one searches, so
/// that nothing moves under the pointer or the typing.
const INVITE_LIST_HEIGHT: f32 = 360.;
/// How long that list waits for the rooms in common before it is filled
/// without them.
const MUTUAL_WAIT: Duration = Duration::from_secs(3);

/// "Invite to Room": the rooms the user can be invited to.
pub(super) struct InviteDialog {
    load: InviteLoad,
    search: Entity<TextInput>,
    /// `None` while loading.
    rooms: Option<Vec<InviteRoom>>,
    /// Which of the rooms found Enter invites to.
    highlight: Option<usize>,
    /// The room an invite is being sent to.
    busy: Option<String>,
    /// Rooms the invite went out for.
    invited: Vec<String>,
    error: Option<SharedString>,
    scroll: UniformListScrollHandle,
}

pub(super) enum CardDialog {
    /// Kick or ban, with an optional reason.
    Moderate {
        action: ModerationAction,
        reason: Entity<TextInput>,
        /// What a ban also deletes.
        delete: DeletePast,
        busy: bool,
        error: Option<SharedString>,
    },
    /// A power change that needs a yes first.
    Power {
        power: i64,
        change: PowerChange,
    },
    Invite(Box<InviteDialog>),
    /// "Verify…": what it is for, and the request.
    Verify {
        busy: bool,
        error: Option<SharedString>,
    },
    /// Taking back a verification that does not hold any more.
    Unverify {
        busy: bool,
        error: Option<SharedString>,
    },
}

impl ProfileCard {
    pub(super) fn close_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.dialog = None;
        if self.only_dialog {
            cx.emit(ProfileCardEvent::Close);
            return;
        }
        self.focus.focus(window, cx);
        cx.notify();
    }

    /// Asks about `action` without showing the card.
    pub(crate) fn ask_alone(
        &mut self,
        action: ModerationAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.only_dialog = true;
        self.open_moderation(action, window, cx);
    }

    pub(super) fn open_moderation(
        &mut self,
        action: ModerationAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let reason = cx.new(|cx| {
            TextInput::new(window, cx)
                .kind(FieldKind::Prose)
                .placeholder(diddy_i18n::t!("Reason (optional)"))
        });
        cx.subscribe_in(
            &reason,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter { .. } => this.confirm_moderation(cx),
                InputEvent::PressEscape => this.close_dialog(window, cx),
                _ => {}
            },
        )
        .detach();
        reason.focus_handle(cx).focus(window, cx);
        self.dialog = Some(CardDialog::Moderate {
            action,
            reason,
            delete: DeletePast::default(),
            busy: false,
            error: None,
        });
        cx.notify();
    }

    fn confirm_moderation(&mut self, cx: &mut Context<Self>) {
        let Some(CardDialog::Moderate {
            action,
            reason,
            delete,
            busy,
            error,
        }) = &mut self.dialog
        else {
            return;
        };
        if *busy {
            return;
        }
        *busy = true;
        *error = None;
        let action = *action;
        let past_ms = delete.past_ms().filter(|_| action == ModerationAction::Ban);
        let reason = reason_of(reason.read(cx).value());
        let task = self.moderate(action, reason.clone(), cx);
        let deletion = past_ms.zip(self.room_id.clone());
        let user_id = self.user.id.clone();
        let name = self.display_name(cx);
        cx.spawn(async move |this, cx| {
            let result = match task {
                Some(task) => task.await,
                None => Ok(()),
            };
            // Only after the ban, so that nothing new arrives, and only if it
            // worked. The card may be closed by now.
            if result.is_ok()
                && let Some((past_ms, room_id)) = deletion
            {
                cx.update(|cx| delete_messages(room_id, user_id, name, past_ms, reason, cx));
            }
            this.update(cx, |this, cx| {
                match result {
                    Ok(()) => {
                        this.dialog = None;
                        if this.only_dialog {
                            cx.emit(ProfileCardEvent::Close);
                        } else {
                            this.follow_change(AwaitedChange::after(action), cx);
                        }
                    }
                    Err(err) => {
                        if let Some(CardDialog::Moderate { busy, error, .. }) = &mut this.dialog {
                            *busy = false;
                            *error = Some(format!("{err:#}").into());
                        }
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// The core command for `action` in the card's room.
    fn moderate(
        &self,
        action: ModerationAction,
        reason: Option<String>,
        cx: &Context<Self>,
    ) -> Option<impl Future<Output = anyhow::Result<()>> + use<>> {
        let room_id = self.room_id.clone()?;
        let targets = Targets {
            users: vec![self.user.id.clone()],
            servers: Vec::new(),
        };
        let run = self
            .state
            .read(cx)
            .core()
            .moderate_users(room_id, action, targets, reason);
        // The commands report per person; here there is one.
        Some(async move {
            let report = run.await?;
            if report.failed.is_empty() {
                Ok(())
            } else {
                Err(anyhow::anyhow!(report.summary(action)))
            }
        })
    }

    /// Unban, Cancel Invite or the answer to a request to join on the notice:
    /// no question, as in the previous
    /// client.
    fn notice_action(&mut self, action: ModerationAction, cx: &mut Context<Self>) {
        if self.notice_busy.is_some() {
            return;
        }
        let Some(task) = self.moderate(action, None, cx) else {
            return;
        };
        self.notice_busy = Some(action);
        self.error = None;
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.notice_busy = None;
                match result {
                    Ok(()) => this.follow_change(AwaitedChange::after(action), cx),
                    Err(err) => this.error = Some(format!("{err:#}").into()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// A level was picked in the power menu.
    pub(super) fn pick_power(&mut self, power: i64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(moderation) = &self.moderation else {
            return;
        };
        match moderation.power_change(power) {
            PowerChange::Apply => self.set_power(power, cx),
            change @ (PowerChange::ConfirmSelfDemotion | PowerChange::ConfirmSharedPower) => {
                self.dialog = Some(CardDialog::Power { power, change });
                self.focus.focus(window, cx);
                cx.notify();
            }
            PowerChange::Unchanged | PowerChange::NotAllowed => {}
        }
    }

    fn set_power(&mut self, power: i64, cx: &mut Context<Self>) {
        let Some(room_id) = self.room_id.clone() else {
            return;
        };
        if self.power_busy {
            return;
        }
        self.power_busy = true;
        self.error = None;
        let task =
            self.state
                .read(cx)
                .core()
                .set_member_power_level(room_id, self.user.id.clone(), power);
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.power_busy = false;
                match result {
                    Ok(()) => this.follow_change(AwaitedChange::Power(power), cx),
                    Err(err) => this.error = Some(format!("{err:#}").into()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    pub(super) fn open_invite(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.invite_openings += 1;
        let opening = self.invite_openings;
        let search = cx.new(|cx| {
            let mut input = TextInput::new(window, cx)
                .kind(FieldKind::Search)
                .placeholder(diddy_i18n::t!("Search rooms"));
            // Down and Tab arrive as events.
            input.set_intercept(true);
            input
        });
        cx.subscribe_in(
            &search,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => this.highlight_match(cx),
                InputEvent::PressUp => this.step_invite(-1, cx),
                InputEvent::PressDown => this.step_invite(1, cx),
                InputEvent::PressTab => window.focus_next(cx),
                InputEvent::PressEnter { .. } => this.invite_highlighted(cx),
                InputEvent::PressEscape => this.close_dialog(window, cx),
                _ => {}
            },
        )
        .detach();
        self.focus.focus(window, cx);
        // Not on a phone, where the keyboard would cover the list.
        focus::offer(&search.focus_handle(cx), window, cx);
        let mutual_known = !matches!(self.mutual, super::Mutual::Loading);
        self.dialog = Some(CardDialog::Invite(Box::new(InviteDialog {
            load: InviteLoad::new(opening, mutual_known),
            search,
            rooms: None,
            highlight: None,
            busy: None,
            invited: Vec::new(),
            error: None,
            scroll: UniformListScrollHandle::new(),
        })));
        let open = self.state.read(cx).core().rooms_open_to_invites();
        cx.spawn(async move |this, cx| {
            let allowed = open
                .await
                .inspect_err(|err| tracing::warn!("reading where one may invite failed: {err:#}"))
                .ok();
            this.update(cx, |this, cx| {
                this.invite_answer(|load| load.permissions(opening, allowed), cx);
            })
            .ok();
        })
        .detach();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(MUTUAL_WAIT).await;
            this.update(cx, |this, cx| {
                this.invite_answer(|load| load.waited(opening), cx);
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Hands an answer to what the open "Invite to Room" waits for, and lists
    /// the rooms if that was the last thing missing.
    pub(super) fn invite_answer(
        &mut self,
        answer: impl FnOnce(&mut InviteLoad) -> Option<Listing>,
        cx: &mut Context<Self>,
    ) {
        let Some(CardDialog::Invite(dialog)) = &mut self.dialog else {
            return;
        };
        let Some(listing) = answer(&mut dialog.load) else {
            return;
        };
        let state = self.state.read(cx);
        let mutual: &[String] = match &self.mutual {
            super::Mutual::Loaded(ids) => ids,
            _ => &[],
        };
        dialog.rooms = Some(invite_candidates(
            &state.rooms,
            &state.spaces,
            mutual,
            self.room_id.as_deref(),
            listing.allowed.as_ref(),
        ));
        // What was typed while it loaded counts.
        self.highlight_match(cx);
    }

    /// Highlights the first room found, once something is typed.
    fn highlight_match(&mut self, cx: &mut Context<Self>) {
        let Some(CardDialog::Invite(dialog)) = &mut self.dialog else {
            return;
        };
        let typed = dialog.search.read(cx).value();
        let found = dialog
            .rooms
            .as_deref()
            .map_or(0, |rooms| matching(rooms, typed).len());
        dialog.highlight = first_match(typed, found);
        dialog.scroll.scroll_to_item(0, ScrollStrategy::Top);
        cx.notify();
    }

    fn step_invite(&mut self, delta: isize, cx: &mut Context<Self>) {
        let Some(CardDialog::Invite(dialog)) = &mut self.dialog else {
            return;
        };
        let typed = dialog.search.read(cx).value();
        let found = dialog
            .rooms
            .as_deref()
            .map_or(0, |rooms| matching(rooms, typed).len());
        dialog.highlight = step_highlight(dialog.highlight, delta, found);
        if let Some(at) = dialog.highlight {
            dialog.scroll.scroll_to_item(at, ScrollStrategy::Nearest);
        }
        cx.notify();
    }

    fn invite_highlighted(&mut self, cx: &mut Context<Self>) {
        let Some(CardDialog::Invite(dialog)) = &self.dialog else {
            return;
        };
        let (Some(at), Some(rooms)) = (dialog.highlight, &dialog.rooms) else {
            return;
        };
        let typed = dialog.search.read(cx).value();
        let Some(room_id) = matching(rooms, typed)
            .get(at)
            .map(|room| room.entry.id.clone())
        else {
            return;
        };
        if !dialog.invited.contains(&room_id) {
            self.invite_to(room_id, cx);
        }
    }

    fn invite_to(&mut self, room_id: String, cx: &mut Context<Self>) {
        let Some(CardDialog::Invite(dialog)) = &mut self.dialog else {
            return;
        };
        if dialog.busy.is_some() {
            return;
        }
        dialog.busy = Some(room_id.clone());
        dialog.error = None;
        let opening = dialog.load.opening();
        let task = self
            .state
            .read(cx)
            .core()
            .invite_user(room_id.clone(), self.user.id.clone());
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if result.is_ok() && this.room_id.as_deref() == Some(room_id.as_str()) {
                    this.follow_change(AwaitedChange::after(ModerationAction::Invite), cx);
                }
                // The dialog may have been closed and opened again.
                if let Some(CardDialog::Invite(dialog)) = &mut this.dialog
                    && dialog.load.opening() == opening
                {
                    dialog.busy = None;
                    match result {
                        Ok(()) => dialog.invited.push(room_id),
                        Err(err) => dialog.error = Some(format!("{err:#}").into()),
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// The rows of "Invite to Room" that are on screen.
    fn invite_rows(&self, range: Range<usize>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Some(CardDialog::Invite(dialog)) = &self.dialog else {
            return Vec::new();
        };
        let Some(rooms) = &dialog.rooms else {
            return Vec::new();
        };
        let theme = cx.theme().clone();
        let found = matching(rooms, dialog.search.read(cx).value());
        range
            .filter_map(|ix| Some((ix, *found.get(ix)?)))
            .map(|(ix, room)| {
                let entry = &room.entry;
                let sent = dialog.invited.contains(&entry.id);
                let sending = dialog.busy.as_deref() == Some(entry.id.as_str());
                let room_id = entry.id.clone();
                let muted = |text: &'static str| {
                    div()
                        .text_size(fs(font_size::CAPTION))
                        .text_color(theme.muted_foreground)
                        .child(text)
                };
                h_flex()
                    .id(SharedString::from(format!("invite-{}", entry.id)))
                    .w_full()
                    .h(fs(40.))
                    .px_2()
                    .gap_2()
                    .rounded(radius::ROW)
                    .when(dialog.highlight == Some(ix), |el| el.bg(theme.list_active))
                    .child(
                        Avatar::new(entry.name.clone())
                            .seed(entry.id.clone())
                            .image(entry.avatar_url.clone())
                            .radius(px(8.))
                            .size(px(28.)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(entry.name.clone()),
                    )
                    .children(room.space.then(|| muted(diddy_i18n::t!("Space"))))
                    .map(|el| {
                        if sending {
                            el.child(Spinner::new().size(px(14.)))
                        } else if sent {
                            el.child(
                                div()
                                    .text_size(fs(font_size::CAPTION))
                                    .text_color(theme.success)
                                    .child(diddy_i18n::t!("Invited")),
                            )
                        } else {
                            focus::control(el, &theme)
                                .cursor_pointer()
                                .hover(|el| el.bg(theme.list_hover))
                                .child(muted(diddy_i18n::t!("Invite")))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.invite_to(room_id.clone(), cx)
                                }))
                        }
                    })
                    .into_any_element()
            })
            .collect()
    }

    /// The list of "Invite to Room", or what stands in its place.
    fn invite_list(&self, dialog: &InviteDialog, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let typed = dialog.search.read(cx).value();
        let searching = !typed.trim().is_empty();
        let found = dialog
            .rooms
            .as_deref()
            .map(|rooms| matching(rooms, typed).len());
        let in_the_middle = || {
            v_flex()
                .h(px(INVITE_LIST_HEIGHT))
                .items_center()
                .justify_center()
        };
        match found {
            None => in_the_middle()
                .child(Spinner::new().size(px(20.)))
                .into_any_element(),
            Some(0) => in_the_middle()
                .text_color(theme.muted_foreground)
                .child(if searching {
                    diddy_i18n::t!("No Results")
                } else {
                    diddy_i18n::t!("There is no room you can invite them to.")
                })
                .into_any_element(),
            Some(count) => uniform_list(
                "profile-invite-rooms",
                count,
                cx.processor(|this, range: Range<usize>, _, cx| this.invite_rows(range, cx)),
            )
            .track_scroll(&dialog.scroll)
            .h(px(INVITE_LIST_HEIGHT))
            .into_any_element(),
        }
    }

    /// The notices at the bottom of the card: blocked, banned, kicked or
    /// invited, and the last error.
    pub(super) fn notices(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let theme = cx.theme().clone();
        let mut notices = Vec::new();
        if self.ignored == Some(true) {
            notices.push(
                notice_box(false, &theme)
                    .child(notice_title(diddy_i18n::t!("Blocked User"), None))
                    .child(
                        div()
                            .text_size(fs(font_size::CAPTION))
                            .child(diddy_i18n::t!("While you ignore this person, you get no messages or invites from them.")),
                    )
                    .into_any_element(),
            );
        }
        if let Some(notice) = self.moderation.as_ref().and_then(|m| m.notice()) {
            let when = notice
                .at_ms
                .map(|ms| format!("{} {}", local_day_label(ms), local_clock_label(ms)));
            let line = |label: &'static str, value: String| {
                h_flex()
                    .flex_wrap()
                    .gap_1()
                    .text_size(fs(font_size::CAPTION))
                    .child(label)
                    .child(div().font_weight(FontWeight::BOLD).child(value))
            };
            let actions = notice.actions.into_iter().enumerate().map(|(ix, offer)| {
                let action = offer.action;
                let button = Button::new(("profile-notice-action", ix), offer.label)
                    .loading(self.notice_busy == Some(action))
                    .on_click(cx.listener(move |this, _, _, cx| this.notice_action(action, cx)));
                if offer.primary {
                    button.primary()
                } else {
                    button.secondary()
                }
            });
            let actions = v_flex().gap_1().children(actions);
            notices.push(
                notice_box(notice.positive, &theme)
                    .child(notice_title(notice.title, when))
                    .children(notice.by.map(|(label, by)| line(label, by)))
                    .child(match notice.reason {
                        Some(reason) => line(diddy_i18n::t!("Reason:"), reason).into_any_element(),
                        None => div()
                            .text_size(fs(font_size::CAPTION))
                            .italic()
                            .child(diddy_i18n::t!("No Reason Provided."))
                            .into_any_element(),
                    })
                    .child(actions)
                    .into_any_element(),
            );
        }
        notices.extend(self.identity_notice(&theme, cx));
        if let Some(error) = self.error.clone() {
            notices.push(
                div()
                    .text_size(fs(font_size::CAPTION))
                    .text_color(theme.danger)
                    .child(error)
                    .into_any_element(),
            );
        }
        notices
    }

    /// The open dialog over the whole window.
    pub(super) fn render_dialog(
        &self,
        viewport: Size<Pixels>,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let theme = cx.theme().clone();
        let name = self.display_name(cx);
        let space = self.moderation.as_ref().is_some_and(|m| m.is_space);
        let cancel = |cx: &mut Context<Self>| {
            Button::new("profile-dialog-cancel", diddy_i18n::t!("Cancel"))
                .secondary()
                .on_click(cx.listener(|this, _, window, cx| this.close_dialog(window, cx)))
        };
        let modal = match self.dialog.as_ref()? {
            CardDialog::Moderate {
                action,
                reason,
                delete,
                busy,
                error,
            } => {
                let action = *action;
                // A space has no messages to delete.
                let deleting = (action == ModerationAction::Ban
                    && !space
                    && self
                        .moderation
                        .as_ref()
                        .is_some_and(|m| m.may_delete_messages))
                .then(|| delete_choice(*delete, *busy, &theme, cx));
                let confirm = Button::new("profile-dialog-confirm", button_label(action))
                    .map(|button| match action {
                        ModerationAction::Kick | ModerationAction::Ban => button.danger(),
                        _ => button.primary(),
                    })
                    .loading(*busy)
                    .on_click(cx.listener(|this, _, _, cx| this.confirm_moderation(cx)));
                Modal::new("profile-moderation", confirm_title(action, &name))
                    .width(px(400.))
                    .child(div().child(confirm_text(action, &name, space)))
                    .child(reason.clone())
                    .children(deleting)
                    .error(error.clone())
                    .footer(cancel(cx))
                    .footer(confirm)
            }
            CardDialog::Power { power, change } => {
                let power = *power;
                let (title, text, button) = change.confirmation()?;
                Modal::new("profile-power", title)
                    .width(px(400.))
                    .child(div().child(text))
                    .footer(cancel(cx))
                    .footer(
                        Button::new("profile-dialog-confirm", button)
                            .primary()
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.close_dialog(window, cx);
                                this.set_power(power, cx);
                            })),
                    )
            }
            CardDialog::Verify { busy, error } => self.verify_dialog(*busy, error.clone(), cx),
            CardDialog::Unverify { busy, error } => self.unverify_dialog(*busy, error.clone(), cx),
            CardDialog::Invite(dialog) => Modal::new(
                "profile-invite",
                diddy_i18n::t!("Invite {{name}}", name = name),
            )
            .width(px(400.))
            .child(dialog.search.clone())
            .child(self.invite_list(dialog, cx))
            .error(dialog.error.clone())
            .footer(
                Button::new("profile-dialog-done", diddy_i18n::t!("Done"))
                    .secondary()
                    .on_click(cx.listener(|this, _, window, cx| this.close_dialog(window, cx))),
            ),
        };
        let modal =
            modal.on_close(cx.listener(|this, _, window, cx| this.close_dialog(window, cx)));
        Some(
            deferred(
                anchored().position(point(px(0.), px(0.))).child(
                    div()
                        .relative()
                        .w(viewport.width)
                        .h(viewport.height)
                        .child(modal),
                ),
            )
            .with_priority(3)
            .into_any_element(),
        )
    }
}

/// "Delete their messages" in the dialog of a ban.
fn delete_choice(
    delete: DeletePast,
    busy: bool,
    theme: &Theme,
    cx: &mut Context<ProfileCard>,
) -> gpui::Div {
    let view = cx.weak_entity();
    let labels = DeletePast::ALL.map(|past| SharedString::from(past.label()));
    let selected = DeletePast::ALL.iter().position(|past| *past == delete);
    let choice = SegmentedControl::new(
        "profile-delete-past",
        labels.to_vec(),
        selected.unwrap_or_default(),
    )
    .disabled(busy)
    .on_select(move |index, _, cx| {
        view.update(cx, |this, cx| {
            if let Some(CardDialog::Moderate { delete, .. }) = &mut this.dialog {
                *delete = DeletePast::ALL[index];
                cx.notify();
            }
        })
        .ok();
    });
    v_flex()
        .gap_1()
        .child(div().child(diddy_i18n::t!("Delete their messages")))
        .child(choice)
        .children((delete != DeletePast::Nothing).then(|| {
            div()
                .text_size(fs(font_size::CAPTION))
                .text_color(theme.muted_foreground)
                .child(diddy_i18n::t!(
                    "This is for everyone in the room and cannot be undone."
                ))
        }))
}

/// Deletes what somebody wrote in the last `past_ms`, once they are banned.
/// That can take minutes, so it has nothing to do with the card and tells of
/// itself in notices, each in the place of the one before.
fn delete_messages(
    room_id: String,
    user_id: String,
    name: String,
    past_ms: u64,
    reason: Option<String>,
    cx: &mut App,
) {
    let state = AppState::global(cx);
    let key = format!("delete-messages:{room_id}:{user_id}");
    state.update(cx, |state, cx| {
        let title = diddy_i18n::t!("Deleting messages…").to_owned();
        state.show_notice(&key, title, name, cx);
    });
    let targets = Targets {
        users: vec![user_id],
        servers: Vec::new(),
    };
    let run =
        state
            .read(cx)
            .core()
            .redact_user_messages(room_id, targets, past_ms, Vec::new(), reason);
    cx.spawn(async move |cx| {
        let (title, body) = match run.await {
            Ok(report) => (deletion_title(&report), report.summary()),
            Err(err) => {
                tracing::warn!("deleting after a ban failed: {err:#}");
                let why =
                    diddy_core::server_words(&err).unwrap_or_else(|| err.root_cause().to_string());
                (diddy_i18n::t!("Could not delete the messages"), why)
            }
        };
        state.update(cx, |state, cx| {
            state.show_notice(&key, title.to_owned(), body, cx)
        });
    })
    .detach();
}

/// The tinted box of a notice: green for invites, red for the rest.
pub(super) fn notice_box(positive: bool, theme: &Theme) -> gpui::Div {
    let (bg, fg) = if positive {
        (theme.success_container, theme.success_on_container)
    } else {
        (theme.critical_container, theme.critical_on_container)
    };
    v_flex()
        .gap_1()
        .p_2()
        .rounded(radius::CONTROL)
        .bg(bg)
        .text_color(fg)
}

pub(super) fn notice_title(title: &'static str, when: Option<String>) -> gpui::Div {
    h_flex()
        .justify_between()
        .gap_2()
        .child(
            div()
                .text_size(fs(font_size::CAPTION))
                .font_weight(FontWeight::SEMIBOLD)
                .child(title),
        )
        .children(when.map(|when| div().text_size(fs(font_size::CAPTION2)).child(when)))
}
