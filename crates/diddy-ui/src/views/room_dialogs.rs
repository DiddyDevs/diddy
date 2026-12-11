//! The dialogs for joining, creating, leaving and forgetting rooms, for
//! creating spaces and for inviting people. One at a time, owned by the workspace; the sidebar, room
//! header and member panel open them.

use std::time::Duration;

use diddy_core::user_directory::{search_term, visible_suggestions};
use diddy_core::{
    AddressError, CreateSpaceRequest, LeaveWarning, NewRoom, UserSuggestion, parse_room_address,
};
use gpui::prelude::*;
use gpui::{AnyElement, Entity, Focusable, FontWeight, SharedString, Window, div, px};

use crate::components::{
    Alert, Avatar, Button, InputEvent, Modal, TextInput, Toggle, h_flex, v_flex,
};
use crate::rail::{self, RailSelection};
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
    Create(CreateForm),
    CreateSpace(SpaceForm),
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

struct CreateForm {
    name: Entity<TextInput>,
    topic: Entity<TextInput>,
    alias: Entity<TextInput>,
    public: bool,
    encrypted: bool,
    /// The selected space, once we know the user may add rooms to it.
    space: Option<(String, String)>,
    in_space: bool,
    /// A room made for calls.
    voice: bool,
    /// Opened by a space's "Add Room": the room goes there, no question.
    fixed_space: bool,
}

/// A minimal Create Space form: name, topic, private/public and address. The
/// full dialog of the previous client comes with the dialogs work of #45.
struct SpaceForm {
    name: Entity<TextInput>,
    topic: Entity<TextInput>,
    address: Entity<TextInput>,
    public: bool,
    /// The space to list it in, from a space's "Add Space".
    parent: Option<String>,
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

    /// Enter submits and Escape closes, from any of the dialog's fields.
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

    fn show_create(
        &mut self,
        space: Option<(String, String)>,
        voice: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = self.input("Name", window, cx);
        let topic = self.input("Topic (optional)", window, cx);
        let alias = self.input("my-room", window, cx);
        name.focus_handle(cx).focus(window, cx);
        self.show(
            Dialog::Create(CreateForm {
                name,
                topic,
                alias,
                public: false,
                encrypted: true,
                in_space: space.is_some(),
                fixed_space: space.is_some(),
                space,
                voice,
            }),
            cx,
        );
    }

    /// "Chat Room" and "Voice Room" of a space's "Add Room".
    pub fn open_create_in(
        &mut self,
        space_id: String,
        space_name: String,
        voice: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.show_create(Some((space_id, space_name)), voice, window, cx);
    }

    pub fn open_create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_create(None, false, window, cx);

        // Offer the selected space only if the server would accept the child.
        let state = self.state.read(cx);
        let RailSelection::Space(space_id) = state.rail.clone() else {
            return;
        };
        let space_name = rail::title(&state.rail, &state.spaces).to_owned();
        let request = state.core().can_add_to_space(space_id.clone());
        let generation = self.generation;
        cx.spawn(async move |this, cx| {
            let allowed = request.await.unwrap_or(false);
            this.update(cx, |this, cx| {
                if this.generation == generation
                    && allowed
                    && let Some(Dialog::Create(form)) = &mut this.dialog
                {
                    form.space = Some((space_id, space_name));
                    form.in_space = true;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// The rail's "+".
    pub fn open_create_space(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_create_space(None, window, cx);
    }

    /// "New Space" of a space's "Add Space".
    pub fn open_create_space_in(
        &mut self,
        parent_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.show_create_space(Some(parent_id), window, cx);
    }

    fn show_create_space(
        &mut self,
        parent: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = self.input("Name", window, cx);
        let topic = self.input("Topic (optional)", window, cx);
        let address = self.input("my-space", window, cx);
        name.focus_handle(cx).focus(window, cx);
        self.show(
            Dialog::CreateSpace(SpaceForm {
                name,
                topic,
                address,
                public: false,
                parent,
            }),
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
            .unwrap_or_else(|| "this room".to_owned());
        let user = self.input("@user:example.org", window, cx);
        // Suggestions follow the typing.
        cx.subscribe_in(&user, window, |this, _, event: &InputEvent, _, cx| {
            if matches!(event, InputEvent::Change) {
                this.suggest(cx);
            }
        })
        .detach();
        let reason = self.input("Reason", window, cx);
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
            Some(Dialog::CreateSpace(_)) => self.create_space(cx),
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
                    self.fail("Enter a Matrix ID like @alice:example.org.", cx);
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

    /// Waits for an invite: the dialog stays open with a success line, as the
    /// previous client's, so more people can be invited.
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
                            *invited = Some(format!("Invited {user_id}.").into());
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

    fn create(&mut self, cx: &mut Context<Self>) {
        let Some(Dialog::Create(form)) = &self.dialog else {
            return;
        };
        let space_id = form
            .space
            .as_ref()
            .filter(|_| form.in_space)
            .map(|(id, _)| id.clone());
        let new = NewRoom {
            name: form.name.read(cx).value().trim().to_owned(),
            topic: form.topic.read(cx).value().trim().to_owned(),
            public: form.public,
            alias: form.alias.read(cx).value().trim().to_owned(),
            encrypted: form.encrypted,
            space_id: space_id.clone(),
            voice: form.voice,
        };
        if new.name.is_empty() {
            self.fail("Give the room a name.", cx);
            return;
        }
        if new.public && new.alias.is_empty() {
            self.fail("A public room needs an address.", cx);
            return;
        }
        let request = self.state.read(cx).core().create_room(new);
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
                    Ok(created) => {
                        this.close(cx);
                        this.state.update(cx, |state, cx| {
                            // The space lists the room only after the next
                            // sync, so stay on it rather than looking for it.
                            match space_id.filter(|_| created.space_error.is_none()) {
                                Some(space) => {
                                    // From a lobby the space can be a
                                    // sub-space of the one on the rail.
                                    let rail = match &state.rail {
                                        RailSelection::Space(_) => state.rail.clone(),
                                        _ => RailSelection::Space(space),
                                    };
                                    state.select_rail(rail, cx);
                                    state.select_room_when_available(created.room_id, cx);
                                }
                                None => state.reveal_room(created.room_id, cx),
                            }
                        });
                        if let Some(error) = created.space_error {
                            this.show_error("Room created", error, cx);
                        }
                    }
                    Err(err) => this.fail(format!("{err:#}"), cx),
                }
            })
            .ok();
        })
        .detach();
    }

    /// The core checks the request (a name, and an address for a public
    /// space) and words the error.
    fn create_space(&mut self, cx: &mut Context<Self>) {
        let Some(Dialog::CreateSpace(form)) = &self.dialog else {
            return;
        };
        let request = CreateSpaceRequest {
            name: form.name.read(cx).value().to_string(),
            topic: Some(form.topic.read(cx).value().to_string()),
            public: form.public,
            address: form
                .public
                .then(|| form.address.read(cx).value().to_string()),
            parent_id: form.parent.clone(),
        };
        let in_parent = form.parent.is_some();
        let request = self.state.read(cx).core().create_space(request);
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
                    Ok(created) => {
                        this.close(cx);
                        // A sub-space shows up in the lobby it was added
                        // from, so stay there.
                        if !in_parent {
                            this.state
                                .update(cx, |state, cx| state.reveal_room(created.room_id, cx));
                        }
                        if let Some(error) = created.space_error {
                            this.show_error("Space created", error, cx);
                        }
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
                Button::new("room-dialog-cancel", "Cancel")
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
                Button::new("room-dialog-cancel", "Cancel")
                    .secondary()
                    .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
            )
    }

    fn render_create(&self, form: &CreateForm, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let view = cx.weak_entity();
        let toggle = |id: &'static str, checked: bool, change: fn(&mut CreateForm, bool)| {
            let view = view.clone();
            Toggle::new(id, checked).on_change(move |on, _, cx| {
                view.update(cx, |this, cx| {
                    if let Some(Dialog::Create(form)) = &mut this.dialog {
                        change(form, on);
                        cx.notify();
                    }
                })
                .ok();
            })
        };
        let option = |title: String, hint: &'static str, control: Toggle| {
            h_flex()
                .gap_3()
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(title)
                        .child(muted(hint, &theme)),
                )
                .child(control)
        };

        let mut body = v_flex()
            .gap_3()
            .child(form.name.clone())
            .child(form.topic.clone())
            .child(option(
                "Public room".into(),
                "Anyone can join with the address. Otherwise people need an invite.",
                toggle("create-public", form.public, |form, on| form.public = on),
            ));
        body = if form.public {
            body.child(
                v_flex()
                    .gap_1()
                    .child("Address")
                    .child(form.alias.clone())
                    .child(muted("The part between # and your server's name.", &theme)),
            )
        } else {
            body.child(option(
                "End-to-end encryption".into(),
                "Only members can read messages. It cannot be turned off later.",
                toggle("create-encrypted", form.encrypted, |form, on| {
                    form.encrypted = on
                }),
            ))
        };
        if let Some((_, space)) = &form.space
            && !form.fixed_space
        {
            body = body.child(option(
                format!("Add to {space}"),
                "Lists the room in this space.",
                toggle("create-in-space", form.in_space, |form, on| {
                    form.in_space = on
                }),
            ));
        }
        let title = match (form.fixed_space, form.voice) {
            (true, true) => "New Voice Room",
            (true, false) => "New Chat Room",
            (false, _) => "Create room",
        };
        self.modal(title.into(), "Create", cx)
            .child(body)
            .children(self.render_error(&theme))
            .into_any_element()
    }

    fn render_create_space(&self, form: &SpaceForm, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let view = cx.weak_entity();
        let public = Toggle::new("create-space-public", form.public).on_change(move |on, _, cx| {
            view.update(cx, |this, cx| {
                if let Some(Dialog::CreateSpace(form)) = &mut this.dialog {
                    form.public = on;
                    cx.notify();
                }
            })
            .ok();
        });
        let mut body = v_flex()
            .gap_3()
            .child(form.name.clone())
            .child(form.topic.clone())
            .child(
                h_flex()
                    .gap_3()
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child("Public space")
                            .child(muted(
                                "Anyone can join with the address. Otherwise people need an \
                                 invite.",
                                &theme,
                            )),
                    )
                    .child(public),
            );
        if form.public {
            body = body.child(
                v_flex()
                    .gap_1()
                    .child("Address")
                    .child(form.address.clone())
                    .child(muted("The part between # and your server's name.", &theme)),
            );
        }
        let title = if form.parent.is_some() {
            "New Space"
        } else {
            "Create space"
        };
        self.modal(title.into(), "Create", cx)
            .child(body)
            .children(self.render_error(&theme))
            .into_any_element()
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

/// The previous client's examples under "Join with Address"; the first is
/// also the field's placeholder.
const JOIN_EXAMPLES: [&str; 3] = [
    "#community:server",
    "https://matrix.to/#/#community:server",
    "https://matrix.to/#/!xYzAj?via=server",
];

/// What "Join with Address" says about an address it cannot open. The
/// previous client has one message for every kind of mistake and none for an
/// empty field, which it does not submit.
fn join_address_error(err: AddressError) -> Option<&'static str> {
    match err {
        AddressError::Empty => None,
        AddressError::IsUser
        | AddressError::MissingServer
        | AddressError::UnsupportedLink
        | AddressError::Invalid => Some("Invalid Address"),
    }
}

fn muted(text: &'static str, theme: &Theme) -> impl IntoElement + use<> {
    div()
        .text_xs()
        .text_color(theme.muted_foreground)
        .child(text)
}

impl Render for RoomDialogs {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let Some(dialog) = &self.dialog else {
            return div().into_any_element();
        };
        match dialog {
            Dialog::Join { address } => {
                self.modal("Join with Address".into(), "Open", cx)
                    .child(
                        v_flex()
                            .gap_2()
                            .child(div().child(
                                "Enter public address to join the community. Addresses looks like:",
                            ))
                            .child(
                                v_flex()
                                    .pl_4()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .children(JOIN_EXAMPLES.iter().map(|example| {
                                        h_flex().gap_2().child("•").child(*example)
                                    })),
                            ),
                    )
                    .child(
                        v_flex()
                            .gap_1()
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .child("Address"),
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
                    .into_any_element()
            }
            Dialog::Create(form) => self.render_create(form, cx),
            Dialog::CreateSpace(form) => self.render_create_space(form, cx),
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
                self.alert(format!("Leave {name}?"), "Leave", cx)
                    .text(wording.consequence)
                    .children(warning)
                    .children(self.render_error(&theme))
                    .into_any_element()
            }
            Dialog::Forget { name, .. } => self
                .alert(format!("Forget {name}?"), "Forget", cx)
                .text(
                    "The room and its history are removed from your account. Joining it again \
                     may take a new invite.",
                )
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
                self.modal(format!("Invite to {name}"), "Invite", cx)
                    .child(
                        v_flex()
                            .gap_1()
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .child("User ID"),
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
                                    .child("Reason (Optional)"),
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
                    Button::new("room-dialog-ok", "OK")
                        .primary()
                        .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
                )
                .into_any_element(),
        }
    }
}

/// What the leave dialog says while it checks and what leaving does, for a
/// room or, as the previous client's `LeaveSpacePrompt` asks, a space.
struct LeaveWording {
    checking: &'static str,
    consequence: &'static str,
}

fn leave_wording(space: bool) -> LeaveWording {
    if space {
        LeaveWording {
            checking: "Checking who else is in the space…",
            consequence: "Are you sure you want to leave this space?",
        }
    } else {
        LeaveWording {
            checking: "Checking who else is in the room…",
            consequence: "You will stop receiving messages from this room.",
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
