//! The dialogs for joining, creating, leaving and forgetting rooms, for
//! creating spaces and for inviting people. One at a time, owned by the workspace; the sidebar, room
//! header and member panel open them.

mod create;

use std::time::Duration;

use diddy_core::user_directory::{search_term, visible_suggestions};
use diddy_core::{AddressError, LeaveWarning, UserSuggestion, parse_room_address};
use gpui::prelude::*;
use gpui::{AnyElement, Entity, Focusable, FontWeight, SharedString, Window, div, px};

use crate::components::{Alert, Avatar, Button, InputEvent, Modal, TextInput, h_flex, v_flex};
use crate::rail;
use crate::state::AppState;
use crate::theme::{ActiveTheme as _, Theme};

/// How long the typing pauses before the user directory is asked.
const SUGGEST_DELAY: Duration = Duration::from_millis(300);

pub struct RoomDialogs {
    state: Entity<AppState>,
    dialog: Option<Dialog>,
    /// A command of the open dialog is running.
    busy: bool,
    error: Option<SharedString>,
    /// Changes with every dialog, so a late result of a closed one is ignored.
    generation: u64,
    /// Changes with every change of the invite dialog's "User ID", so only
    /// the last search is answered.
    search_serial: u64,
}

enum Dialog {
    Join {
        address: Entity<TextInput>,
    },
    /// "Create room" and "create space".
    Create(Box<create::CreateForm>),
    Leave {
        room_id: String,
        name: String,
        /// Leaving a space, with its own wording.
        space: bool,
        check: LeaveCheck,
    },
    Forget {
        room_id: String,
        name: String,
    },
    Invite {
        room_id: String,
        name: String,
        user: Entity<TextInput>,
        reason: Entity<TextInput>,
        /// People of the user directory that match the "User ID".
        suggestions: Vec<UserSuggestion>,
        /// Who was invited last, for the success line.
        invited: Option<SharedString>,
    },
    /// Something failed outside of a dialog; the message is in `error`.
    Failed {
        title: SharedString,
    },
}

#[derive(Clone, Copy)]
enum LeaveCheck {
    Pending,
    Done(Option<LeaveWarning>),
    /// Leaving still works; there is just nothing to warn with.
    Failed,
}

impl RoomDialogs {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            state: AppState::global(cx),
            dialog: None,
            busy: false,
            error: None,
            generation: 0,
            search_serial: 0,
        }
    }

    pub fn is_open(&self) -> bool {
        self.dialog.is_some()
    }

    fn show(&mut self, dialog: Dialog, cx: &mut Context<Self>) {
        self.dialog = Some(dialog);
        self.busy = false;
        self.error = None;
        self.generation += 1;
        cx.notify();
    }

    pub fn close(&mut self, cx: &mut Context<Self>) {
        self.dialog = None;
        self.busy = false;
        self.error = None;
        self.generation += 1;
        cx.notify();
    }

    /// Enter submits and Escape closes, from any of the dialog's fields, and
    /// an edit clears the error.
    fn input(
        &self,
        placeholder: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<TextInput> {
        let input = cx.new(|cx| TextInput::new(window, cx).placeholder(placeholder));
        cx.subscribe_in(
            &input,
            window,
            |this, _, event: &InputEvent, _, cx| match event {
                InputEvent::Change => this.edited(cx),
                InputEvent::PressEnter { .. } => this.submit(cx),
                InputEvent::PressEscape => this.close(cx),
                _ => {}
            },
        )
        .detach();
        input
    }

    pub fn open_join(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let address = self.input(JOIN_EXAMPLES[0], window, cx);
        address.focus_handle(cx).focus(window, cx);
        self.show(Dialog::Join { address }, cx);
    }

    /// The join dialog with `address` filled in, e.g. for a room someone mentioned.
    pub fn open_join_at(&mut self, address: &str, window: &mut Window, cx: &mut Context<Self>) {
        let input = self.input(JOIN_EXAMPLES[0], window, cx);
        input.update(cx, |input, cx| input.set_value(address, window, cx));
        input.focus_handle(cx).focus(window, cx);
        self.show(Dialog::Join { address: input }, cx);
    }

    pub fn open_leave(&mut self, room_id: String, name: String, cx: &mut Context<Self>) {
        self.open_leave_dialog(room_id, name, false, cx);
    }

    /// "Leave Space" of a space's menu.
    pub fn open_leave_space(&mut self, space_id: String, name: String, cx: &mut Context<Self>) {
        self.open_leave_dialog(space_id, name, true, cx);
    }

    fn open_leave_dialog(
        &mut self,
        room_id: String,
        name: String,
        space: bool,
        cx: &mut Context<Self>,
    ) {
        let request = self.state.read(cx).core().leave_check(room_id.clone());
        self.show(
            Dialog::Leave {
                room_id,
                name,
                space,
                check: LeaveCheck::Pending,
            },
            cx,
        );
        let generation = self.generation;
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                if let Some(Dialog::Leave { check, .. }) = &mut this.dialog {
                    *check = match result {
                        Ok(warning) => LeaveCheck::Done(warning),
                        Err(err) => {
                            tracing::warn!("checking before leaving failed: {err:#}");
                            LeaveCheck::Failed
                        }
                    };
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    pub fn open_forget(&mut self, room_id: String, name: String, cx: &mut Context<Self>) {
        self.show(Dialog::Forget { room_id, name }, cx);
    }

    pub fn open_invite(&mut self, room_id: String, window: &mut Window, cx: &mut Context<Self>) {
        let state = self.state.read(cx);
        let name = state
            .rooms
            .iter()
            .find(|room| room.id == room_id)
            .map(|room| room.title().to_owned())
            .or_else(|| {
                state
                    .spaces
                    .iter()
                    .find(|space| space.id == room_id)
                    .map(|space| space.name.clone())
            })
            .unwrap_or_else(|| diddy_i18n::t!("this room").to_owned());
        let user = self.input("@user:example.org", window, cx);
        // Suggestions follow the typing.
        cx.subscribe_in(&user, window, |this, _, event: &InputEvent, _, cx| {
            if matches!(event, InputEvent::Change) {
                this.suggest(cx);
            }
        })
        .detach();
        let reason = self.input(diddy_i18n::t!("Reason"), window, cx);
        user.focus_handle(cx).focus(window, cx);
        self.show(
            Dialog::Invite {
                room_id,
                name,
                user,
                reason,
                suggestions: Vec::new(),
                invited: None,
            },
            cx,
        );
    }

    /// Looks the "User ID" up in the user directory once the typing pauses.
    fn suggest(&mut self, cx: &mut Context<Self>) {
        let Some(Dialog::Invite {
            user,
            invited,
            suggestions,
            ..
        }) = &mut self.dialog
        else {
            return;
        };
        *invited = None;
        let typed = user.read(cx).value().to_owned();
        self.search_serial += 1;
        let serial = self.search_serial;
        let Some(term) = search_term(&typed) else {
            suggestions.clear();
            cx.notify();
            return;
        };
        let generation = self.generation;
        let state = self.state.clone();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SUGGEST_DELAY).await;
            let request = this
                .update(cx, |this, cx| {
                    (this.search_serial == serial && this.generation == generation)
                        .then(|| state.read(cx).core().search_users(term))
                })
                .ok()
                .flatten();
            let Some(request) = request else {
                return;
            };
            let result = request.await;
            this.update(cx, |this, cx| {
                if this.search_serial != serial || this.generation != generation {
                    return;
                }
                if let Some(Dialog::Invite {
                    user, suggestions, ..
                }) = &mut this.dialog
                {
                    // A failed search only leaves the list empty; typing the
                    // full ID still works.
                    let found = result.unwrap_or_default();
                    *suggestions = visible_suggestions(user.read(cx).value(), found);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Reports a failure of an action that has no dialog of its own.
    pub fn show_error(
        &mut self,
        title: impl Into<SharedString>,
        message: String,
        cx: &mut Context<Self>,
    ) {
        self.show(
            Dialog::Failed {
                title: title.into(),
            },
            cx,
        );
        self.error = Some(message.into());
    }

    /// The user changed a field, so the error about the old value is stale.
    fn edited(&mut self, cx: &mut Context<Self>) {
        if self.error.take().is_some() {
            cx.notify();
        }
    }

    fn fail(&mut self, message: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.busy = false;
        self.error = Some(message.into());
        cx.notify();
    }

    fn submit(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        match &self.dialog {
            Some(Dialog::Join { .. }) => self.join(cx),
            Some(Dialog::Create(_)) => self.create(cx),
            Some(Dialog::Leave { room_id, .. }) => {
                let request = self.state.read(cx).core().leave_room(room_id.clone());
                self.run(request, cx);
            }
            Some(Dialog::Forget { room_id, .. }) => {
                let request = self.state.read(cx).core().forget_room(room_id.clone());
                self.run(request, cx);
            }
            Some(Dialog::Invite {
                room_id,
                user,
                reason,
                ..
            }) => {
                let user_id = user.read(cx).value().trim().to_owned();
                if !rail::looks_like_user_id(&user_id) {
                    self.fail(
                        diddy_i18n::t!("Enter a Matrix ID like @alice:example.org."),
                        cx,
                    );
                    return;
                }
                let reason = reason.read(cx).value().trim().to_owned();
                let request = self.state.read(cx).core().invite_user_with_reason(
                    room_id.clone(),
                    user_id.clone(),
                    (!reason.is_empty()).then_some(reason),
                );
                self.invite(request, user_id, cx);
            }
            Some(Dialog::Failed { .. }) => self.close(cx),
            None => {}
        }
    }

    fn invite(
        &mut self,
        request: diddy_core::CoreFuture<()>,
        user_id: String,
        cx: &mut Context<Self>,
    ) {
        self.busy = true;
        self.error = None;
        cx.notify();
        let generation = self.generation;
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update_in(cx, |this, window, cx| {
                if this.generation != generation {
                    return;
                }
                this.busy = false;
                match result {
                    Ok(()) => {
                        if let Some(Dialog::Invite {
                            user,
                            reason,
                            suggestions,
                            invited,
                            ..
                        }) = &mut this.dialog
                        {
                            user.update(cx, |input, cx| input.set_value("", window, cx));
                            reason.update(cx, |input, cx| input.set_value("", window, cx));
                            suggestions.clear();
                            *invited = Some(
                                diddy_i18n::t!("Invited {{user_id}}.", user_id = user_id).into(),
                            );
                        }
                    }
                    Err(err) => this.error = Some(format!("{err:#}").into()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Waits for a command: closes the dialog on success, shows the error
    /// otherwise.
    fn run(&mut self, request: diddy_core::CoreFuture<()>, cx: &mut Context<Self>) {
        self.busy = true;
        self.error = None;
        cx.notify();
        let generation = self.generation;
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                match result {
                    Ok(()) => this.close(cx),
                    Err(err) => this.fail(format!("{err:#}"), cx),
                }
            })
            .ok();
        })
        .detach();
    }

    fn join(&mut self, cx: &mut Context<Self>) {
        let Some(Dialog::Join { address }) = &self.dialog else {
            return;
        };
        let address = address.read(cx).value().trim().to_owned();
        // Typos are reported without a round trip.
        if let Err(err) = parse_room_address(&address) {
            match join_address_error(err) {
                Some(message) => self.fail(message, cx),
                None => {
                    self.error = None;
                    cx.notify();
                }
            }
            return;
        }
        let request = self.state.read(cx).core().join_room(address);
        self.busy = true;
        self.error = None;
        cx.notify();
        let generation = self.generation;
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                match result {
                    Ok(room_id) => {
                        this.close(cx);
                        this.state
                            .update(cx, |state, cx| state.reveal_room(room_id, cx));
                    }
                    Err(err) => this.fail(format!("{err:#}"), cx),
                }
            })
            .ok();
        })
        .detach();
    }

    /// Cancel plus the main action.
    fn modal(&self, title: String, action: &'static str, cx: &mut Context<Self>) -> Modal {
        Modal::new("room-dialog", title)
            .on_close(cx.listener(|this, _, _, cx| this.close(cx)))
            .footer(
                Button::new("room-dialog-cancel", diddy_i18n::t!("Cancel"))
                    .ghost()
                    .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
            )
            .footer(
                Button::new("room-dialog-confirm", action)
                    .primary()
                    .loading(self.busy)
                    .on_click(cx.listener(|this, _, _, cx| this.submit(cx))),
            )
    }

    /// The confirmation of something that cannot simply be undone: the
    /// destructive action, then Cancel.
    fn alert(&self, title: String, action: &'static str, cx: &mut Context<Self>) -> Alert {
        Alert::new("room-dialog", title)
            .button(
                Button::new("room-dialog-confirm", action)
                    .danger()
                    .loading(self.busy)
                    .on_click(cx.listener(|this, _, _, cx| this.submit(cx))),
            )
            .button(
                Button::new("room-dialog-cancel", diddy_i18n::t!("Cancel"))
                    .secondary()
                    .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
            )
    }

    fn render_error(&self, theme: &Theme) -> Option<AnyElement> {
        self.error.clone().map(|error| {
            div()
                .text_color(theme.danger)
                .child(error)
                .into_any_element()
        })
    }
}

const JOIN_EXAMPLES: [&str; 3] = [
    "#community:server",
    "https://matrix.to/#/#community:server",
    "https://matrix.to/#/!xYzAj?via=server",
];

fn join_address_error(err: AddressError) -> Option<&'static str> {
    match err {
        AddressError::Empty => None,
        AddressError::IsUser
        | AddressError::MissingServer
        | AddressError::UnsupportedLink
        | AddressError::Invalid => Some(diddy_i18n::t!("Invalid Address")),
    }
}

fn muted(text: &'static str, theme: &Theme) -> impl IntoElement + use<> {
    div()
        .text_xs()
        .text_color(theme.muted_foreground)
        .child(text)
}

impl Render for RoomDialogs {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let Some(dialog) = &self.dialog else {
            return div().into_any_element();
        };
        match dialog {
            Dialog::Join { address } => self
                .modal(
                    diddy_i18n::t!("Join with Address").into(),
                    diddy_i18n::t!("Open"),
                    cx,
                )
                .child(
                    v_flex()
                        .gap_2()
                        .child(div().child(diddy_i18n::t!(
                            "Enter public address to join the community. Addresses looks like:"
                        )))
                        .child(
                            v_flex()
                                .pl_4()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .children(
                                    JOIN_EXAMPLES
                                        .iter()
                                        .map(|example| h_flex().gap_2().child("•").child(*example)),
                                ),
                        ),
                )
                .child(
                    v_flex()
                        .gap_1()
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .child(diddy_i18n::t!("Address")),
                        )
                        .child(address.clone())
                        .children(self.error.clone().map(|error| {
                            div()
                                .text_xs()
                                .font_weight(FontWeight::BOLD)
                                .text_color(theme.danger)
                                .child(error)
                        })),
                )
                .into_any_element(),
            Dialog::Create(form) => self.render_create(form, window, cx),
            Dialog::Leave {
                name, space, check, ..
            } => {
                let wording = leave_wording(*space);
                let warning = match check {
                    LeaveCheck::Pending => Some(muted(wording.checking, &theme).into_any_element()),
                    LeaveCheck::Done(Some(warning)) => Some(
                        div()
                            .when(warning.is_severe(), |el| el.text_color(theme.danger))
                            .child(if *space {
                                warning.space_message()
                            } else {
                                warning.message().to_owned()
                            })
                            .into_any_element(),
                    ),
                    LeaveCheck::Done(None) | LeaveCheck::Failed => None,
                };
                self.alert(
                    diddy_i18n::t!("Leave {{name}}?", name = name),
                    diddy_i18n::t!("Leave"),
                    cx,
                )
                .text(wording.consequence)
                .children(warning)
                .children(self.render_error(&theme))
                .into_any_element()
            }
            Dialog::Forget { name, .. } => self
                .alert(
                    diddy_i18n::t!("Forget {{name}}?", name = name),
                    diddy_i18n::t!("Forget"),
                    cx,
                )
                .text(diddy_i18n::t!(
                    "The room and its history are removed from your account. Joining it again \
                     may take a new invite."
                ))
                .children(self.render_error(&theme))
                .into_any_element(),
            Dialog::Invite {
                name,
                user,
                reason,
                suggestions,
                invited,
                ..
            } => {
                let rows: Vec<_> = suggestions
                    .iter()
                    .enumerate()
                    .map(|(index, person)| {
                        let id = person.user_id.clone();
                        h_flex()
                            .id(gpui::ElementId::named_usize("invite-suggestion", index))
                            .gap_2()
                            .px_2()
                            .py_1()
                            .rounded_md()
                            .items_center()
                            .cursor_pointer()
                            .hover(|el| el.bg(theme.list_hover))
                            .child(
                                Avatar::new(person.name().to_owned())
                                    .seed(person.user_id.clone())
                                    .person()
                                    .image(person.avatar_url.clone())
                                    .size(px(28.)),
                            )
                            .child(
                                v_flex()
                                    .min_w_0()
                                    .child(div().truncate().child(person.name().to_owned()))
                                    .child(
                                        div()
                                            .truncate()
                                            .text_xs()
                                            .text_color(theme.muted_foreground)
                                            .child(person.user_id.clone()),
                                    ),
                            )
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if let Some(Dialog::Invite {
                                    user, suggestions, ..
                                }) = &mut this.dialog
                                {
                                    user.update(cx, |input, cx| {
                                        input.set_value(id.clone(), window, cx)
                                    });
                                    suggestions.clear();
                                    cx.notify();
                                }
                            }))
                    })
                    .collect();
                self.modal(
                    diddy_i18n::t!("Invite to {{name}}", name = name),
                    diddy_i18n::t!("Invite"),
                    cx,
                )
                .child(
                    v_flex()
                        .gap_1()
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .child(diddy_i18n::t!("User ID")),
                        )
                        .child(user.clone()),
                )
                .children((!suggestions.is_empty()).then(|| v_flex().children(rows)))
                .child(
                    v_flex()
                        .gap_1()
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .child(diddy_i18n::t!("Reason (Optional)")),
                        )
                        .child(reason.clone()),
                )
                .children(
                    invited
                        .clone()
                        .map(|text| div().text_color(theme.success).child(text)),
                )
                .children(self.render_error(&theme))
                .into_any_element()
            }
            Dialog::Failed { title } => Modal::new("room-dialog", title.clone())
                .on_close(cx.listener(|this, _, _, cx| this.close(cx)))
                .children(self.render_error(&theme))
                .footer(
                    Button::new("room-dialog-ok", diddy_i18n::t!("OK"))
                        .primary()
                        .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
                )
                .into_any_element(),
        }
    }
}

struct LeaveWording {
    checking: &'static str,
    consequence: &'static str,
}

fn leave_wording(space: bool) -> LeaveWording {
    if space {
        LeaveWording {
            checking: diddy_i18n::t!("Checking who else is in the space…"),
            consequence: diddy_i18n::t!("Are you sure you want to leave this space?"),
        }
    } else {
        LeaveWording {
            checking: diddy_i18n::t!("Checking who else is in the room…"),
            consequence: diddy_i18n::t!("You will stop receiving messages from this room."),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leaving_a_space_asks_like_the_previous_client() {
        let space = leave_wording(true);
        assert_eq!(
            space.consequence,
            "Are you sure you want to leave this space?"
        );
        assert!(space.checking.contains("space"));
        let room = leave_wording(false);
        assert_eq!(
            room.consequence,
            "You will stop receiving messages from this room."
        );
    }

    #[test]
    fn join_shows_the_old_message_for_every_mistake() {
        for input in [
            "@ava:example.org",
            "#room",
            "https://example.org/room",
            "room",
        ] {
            let err = parse_room_address(input).unwrap_err();
            assert_eq!(join_address_error(err), Some("Invalid Address"), "{input}");
        }
    }

    #[test]
    fn join_says_nothing_for_an_empty_field() {
        let err = parse_room_address("   ").unwrap_err();
        assert_eq!(join_address_error(err), None);
    }

    #[test]
    fn join_examples_parse() {
        for example in JOIN_EXAMPLES {
            assert!(parse_room_address(example).is_ok(), "{example}");
        }
    }
}
