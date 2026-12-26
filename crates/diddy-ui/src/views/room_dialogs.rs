//! The dialogs for joining, creating, leaving and forgetting rooms, for
//! creating spaces and for inviting people. One at a time, owned by the workspace; the sidebar, room
//! header and member panel open them.

pub(super) mod choice;
mod create;
pub(super) mod people;

use diddy_core::member_moderation::reason_of;
use diddy_core::{AddressError, AskFirst, LeaveWarning, RoomAddress, parse_room_address};
use gpui::prelude::*;
use gpui::{AnyElement, Entity, Focusable, SharedString, Window, div, px};

use self::choice::field;
use self::people::{PeopleEvent, PeoplePicker};
use crate::components::{Alert, Button, InputEvent, Modal, TextInput, h_flex, v_flex};
use crate::native::FieldKind;
use crate::state::AppState;
use crate::theme::{ActiveTheme as _, Theme, font_size, fs};

pub struct RoomDialogs {
    state: Entity<AppState>,
    dialog: Option<Dialog>,
    /// A command of the open dialog is running.
    busy: bool,
    error: Option<SharedString>,
    /// Changes with every dialog, so a late result of a closed one is ignored.
    generation: u64,
}

enum Dialog {
    Join {
        address: Entity<TextInput>,
    },
    /// Asking the members of a room for an invite.
    Ask {
        address: RoomAddress,
        /// The room's name or address, whichever is known.
        name: String,
        reason: Entity<TextInput>,
        /// The user has asked before.
        asked: bool,
    },
    /// The request to join went out.
    Asked,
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
        people: Entity<PeoplePicker>,
        reason: Entity<TextInput>,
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
        }
    }

    pub fn is_open(&self) -> bool {
        self.dialog.is_some()
    }

    /// Whether a link of another program must not take the place of the dialog.
    /// The one to join with is where the link before it led.
    pub fn is_unfinished(&self) -> bool {
        let dialog = self.dialog.as_ref();
        dialog.is_some_and(|dialog| !matches!(dialog, Dialog::Join { .. }))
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
    /// an edit clears the error and may enable the main button.
    fn input(
        &self,
        placeholder: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<TextInput> {
        let input = cx.new(|cx| {
            TextInput::new(window, cx)
                .kind(FieldKind::Name)
                .placeholder(placeholder)
        });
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

    /// Offers to ask for an invite, after a join of `address` was refused with
    /// [`AskFirst`]. `name` is the room's, if known.
    pub fn open_ask(
        &mut self,
        address: RoomAddress,
        name: Option<String>,
        asked: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let reason = self.input(diddy_i18n::t!("Reason"), window, cx);
        reason.focus_handle(cx).focus(window, cx);
        self.show(
            Dialog::Ask {
                name: name.unwrap_or_else(|| address.target.clone()),
                address,
                reason,
                asked,
            },
            cx,
        );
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
        let people = cx.new(|cx| PeoplePicker::new(diddy_i18n::t!("To"), false, window, cx));
        cx.subscribe(&people, |this, _, event: &PeopleEvent, cx| match event {
            PeopleEvent::Changed => {
                if let Some(Dialog::Invite { invited, .. }) = &mut this.dialog {
                    *invited = None;
                }
                this.edited(cx);
                cx.notify();
            }
            PeopleEvent::Submit => this.submit(cx),
            PeopleEvent::Escape => this.close(cx),
        })
        .detach();
        // Until they are known, or if they cannot be loaded, everybody is
        // offered, and the server says who needs no invite.
        let members = self.state.read(cx).core().room_members(room_id.clone());
        let picker = people.downgrade();
        cx.spawn(async move |_, cx| match members.await {
            Ok(room) => {
                picker
                    .update(cx, |people, cx| people.members_loaded(&room.members, cx))
                    .ok();
            }
            Err(err) => tracing::warn!("loading the members for the invite failed: {err:#}"),
        })
        .detach();
        let reason = self.input(diddy_i18n::t!("Reason"), window, cx);
        people.focus_handle(cx).focus(window, cx);
        self.show(
            Dialog::Invite {
                room_id,
                name,
                people,
                reason,
                invited: None,
            },
            cx,
        );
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
        self.error = None;
        cx.notify();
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
            Some(Dialog::Ask {
                address, reason, ..
            }) => {
                let reason = reason_of(reason.read(cx).value());
                let core = self.state.read(cx).core();
                let request = core.ask_to_join(address.clone(), reason);
                self.ask(request, cx);
            }
            Some(Dialog::Asked) => self.close(cx),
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
                people,
                reason,
                ..
            }) => {
                let targets = people.read(cx).targets(cx);
                if targets.is_empty() {
                    self.fail(
                        diddy_i18n::t!("Enter a Matrix ID like @alice:example.org."),
                        cx,
                    );
                    return;
                }
                let reason = reason.read(cx).value().trim().to_owned();
                let reason = (!reason.is_empty()).then_some(reason);
                let core = self.state.read(cx).core().clone();
                let requests = targets
                    .into_iter()
                    .map(|user_id| {
                        let request = core.invite_user_with_reason(
                            room_id.clone(),
                            user_id.clone(),
                            reason.clone(),
                        );
                        (user_id, request)
                    })
                    .collect();
                self.invite(requests, cx);
            }
            Some(Dialog::Failed { .. }) => self.close(cx),
            None => {}
        }
    }

    /// Invites everybody who is chosen. The dialog stays open for more, says
    /// who got an invite and keeps the chips of those who did not.
    fn invite(
        &mut self,
        requests: Vec<(String, diddy_core::CoreFuture<()>)>,
        cx: &mut Context<Self>,
    ) {
        self.busy = true;
        self.error = None;
        cx.notify();
        let generation = self.generation;
        cx.spawn(async move |this, cx| {
            let mut done = Vec::new();
            let mut failed = Vec::new();
            for (user_id, request) in requests {
                match request.await {
                    Ok(()) => done.push(user_id),
                    Err(err) => failed.push(format!("{user_id}: {err:#}")),
                }
            }
            this.update_in(cx, |this, window, cx| {
                if this.generation != generation {
                    return;
                }
                this.busy = false;
                if let Some(Dialog::Invite {
                    people,
                    reason,
                    invited,
                    ..
                }) = &mut this.dialog
                {
                    people.update(cx, |people, cx| people.finish(&done, window, cx));
                    if failed.is_empty() {
                        reason.update(cx, |input, cx| input.set_value("", window, cx));
                    }
                    *invited = (!done.is_empty()).then(|| {
                        diddy_i18n::t!("Invited {{user_id}}.", user_id = done.join(", ")).into()
                    });
                }
                if !failed.is_empty() {
                    this.error = Some(failed.join("\n").into());
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Waits for the request to join to go out, then says what comes next.
    fn ask(&mut self, request: diddy_core::CoreFuture<()>, cx: &mut Context<Self>) {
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
                    Ok(()) => this.show(Dialog::Asked, cx),
                    Err(err) => this.fail(format!("{err:#}"), cx),
                }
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
        let address = match parse_room_address(&address) {
            Ok(address) => address,
            Err(err) => {
                match join_address_error(err) {
                    Some(message) => self.fail(message, cx),
                    None => {
                        self.error = None;
                        cx.notify();
                    }
                }
                return;
            }
        };
        let ticket = self.state.update(cx, |state, _| state.ask_for_room());
        let request = self.state.read(cx).core().join_room_at(address.clone());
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
                match result {
                    Ok(room_id) => {
                        this.close(cx);
                        this.state
                            .update(cx, |state, cx| state.reveal_asked_room(ticket, room_id, cx));
                    }
                    Err(err) => match err.downcast_ref::<AskFirst>() {
                        Some(ask) => this.open_ask(address, None, ask.asked, window, cx),
                        None => this.fail(format!("{err:#}"), cx),
                    },
                }
            })
            .ok();
        })
        .detach();
    }

    /// Cancel plus the main action, which waits until the form is filled in.
    fn modal(
        &self,
        title: String,
        action: &'static str,
        ready: bool,
        cx: &mut Context<Self>,
    ) -> Modal {
        Modal::new("room-dialog", title)
            .on_close(cx.listener(|this, _, _, cx| this.close(cx)))
            .dismiss_button(
                Button::new("room-dialog-cancel", diddy_i18n::t!("Cancel"))
                    .ghost()
                    .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
            )
            .footer(
                Button::new("room-dialog-confirm", action)
                    .primary()
                    .loading(self.busy)
                    .disabled(!ready)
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
    "https://matrix.to/#/!xYzAj:server?via=server",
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
                    diddy_i18n::t!("Join"),
                    !address.read(cx).value().trim().is_empty(),
                    cx,
                )
                .child(
                    div()
                        .text_color(theme.muted_foreground)
                        .child(diddy_i18n::t!("Enter the address of a room or space.")),
                )
                .child(
                    field(diddy_i18n::t!("Address"), address.clone(), &theme).children(
                        self.error.clone().map(|error| {
                            div()
                                .text_size(fs(font_size::CAPTION))
                                .text_color(theme.danger)
                                .child(error)
                        }),
                    ),
                )
                .child(
                    v_flex()
                        .gap(px(2.))
                        .text_size(fs(font_size::CAPTION))
                        .text_color(theme.muted_foreground)
                        .child(diddy_i18n::t!("Addresses look like:"))
                        .children(JOIN_EXAMPLES.iter().map(|example| {
                            h_flex()
                                .font_family(crate::assets::MONO_FONT)
                                .child(*example)
                        })),
                )
                .into_any_element(),
            Dialog::Ask {
                name,
                reason,
                asked,
                ..
            } => self
                .modal(
                    diddy_i18n::t!("Ask to Join {{name}}", name = name),
                    if *asked {
                        diddy_i18n::t!("Ask Again")
                    } else {
                        diddy_i18n::t!("Ask to Join")
                    },
                    true,
                    cx,
                )
                .child(
                    div()
                        .text_color(theme.muted_foreground)
                        .child(AskFirst { asked: *asked }.to_string()),
                )
                .child(field(
                    diddy_i18n::t!("Reason (Optional)"),
                    reason.clone(),
                    &theme,
                ))
                .error(self.error.clone())
                .into_any_element(),
            Dialog::Asked => Modal::new("room-dialog", diddy_i18n::t!("Request Sent"))
                .on_close(cx.listener(|this, _, _, cx| this.close(cx)))
                .child(AskFirst { asked: true }.to_string())
                .footer(
                    Button::new("room-dialog-ok", diddy_i18n::t!("OK"))
                        .primary()
                        .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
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
                                warning.message()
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
                people,
                reason,
                invited,
                ..
            } => {
                let ready = !people.read(cx).targets(cx).is_empty();
                self.modal(
                    diddy_i18n::t!("Invite to {{name}}", name = name),
                    diddy_i18n::t!("Invite"),
                    ready,
                    cx,
                )
                .child(people.clone())
                .child(field(
                    diddy_i18n::t!("Reason (Optional)"),
                    reason.clone(),
                    &theme,
                ))
                .children(
                    invited
                        .clone()
                        .map(|text| div().text_color(theme.success).child(text)),
                )
                .error(self.error.clone())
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
