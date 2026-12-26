use std::time::Duration;

use diddy_core::create_options::{can_knock, creators_supported};
use diddy_core::{CreateOptions, CreateSpaceRequest, NewRoom, RoomAccess, RoomVersions};
use gpui::prelude::*;
use gpui::{AnyElement, Div, Entity, Focusable as _, FontWeight, SharedString, Window, div, px};

use super::choice::{Choice, field, radio_cards, switch_row};
use super::{Dialog, RoomDialogs};
use crate::components::{Button, InputEvent, TextInput, focus, h_flex, icon, v_flex};
use crate::create_model::{
    ADDRESS_TAKEN, Address, Kind, access, access_choices, access_icon, access_text, action,
    address_text, founder_suggestions, refusal, title,
};
use crate::icons::Icon;
use crate::rail::{self, RailSelection};
use crate::theme::{ActiveTheme as _, Theme, font_size, fs, radius};
use diddy_i18n::t;

/// How long the typing pauses before the address is checked.
const ADDRESS_DELAY: Duration = Duration::from_millis(500);

pub(super) struct CreateForm {
    kind: Kind,
    /// Opened for one type, so there are no type tiles.
    type_fixed: bool,
    name: Entity<TextInput>,
    topic: Entity<TextInput>,
    address: Entity<TextInput>,
    founder: Entity<TextInput>,
    /// The access tile the user picked, if any.
    picked: Option<RoomAccess>,
    encrypted: bool,
    knock: bool,
    federate: bool,
    advanced: bool,
    /// What the server offers; empty until it has said.
    versions: RoomVersions,
    /// The version the user picked, if not the server's default.
    version: Option<String>,
    founders: Vec<String>,
    address_state: Address,
    /// Changes with every edit of the address, so only the last is checked.
    address_serial: u64,
    /// The space it can go into: ID and name.
    space: Option<(String, String)>,
    in_space: bool,
    /// Opened from that space: it goes there, no question.
    fixed_space: bool,
}

impl CreateForm {
    fn version(&self) -> &str {
        self.version.as_deref().unwrap_or(&self.versions.default)
    }

    fn space_id(&self) -> Option<&str> {
        self.space
            .as_ref()
            .filter(|_| self.in_space)
            .map(|(id, _)| id.as_str())
    }

    fn choices(&self) -> Vec<RoomAccess> {
        access_choices(self.space_id().is_some(), self.version())
    }

    fn access(&self) -> RoomAccess {
        access(self.picked, &self.choices())
    }
}

impl RoomDialogs {
    /// "Create Room" of the room list, which offers the selected space.
    pub fn open_create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_create(Kind::ChatRoom, false, None, window, cx);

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
                if this.generation == generation && allowed {
                    this.edit_form(cx, |form| {
                        form.space = Some((space_id, space_name));
                        form.in_space = true;
                    });
                }
            })
            .ok();
        })
        .detach();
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
        let kind = if voice {
            Kind::VoiceRoom
        } else {
            Kind::ChatRoom
        };
        self.show_create(kind, true, Some((space_id, space_name)), window, cx);
    }

    /// The rail's "+".
    pub fn open_create_space(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_create(Kind::Space, true, None, window, cx);
    }

    /// "New Space" of a space's "Add Space".
    pub fn open_create_space_in(
        &mut self,
        parent_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = rail::title(
            &RailSelection::Space(parent_id.clone()),
            &self.state.read(cx).spaces,
        )
        .to_owned();
        self.show_create(Kind::Space, true, Some((parent_id, name)), window, cx);
    }

    fn show_create(
        &mut self,
        kind: Kind,
        type_fixed: bool,
        space: Option<(String, String)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = self.input(t!("Name"), window, cx);
        let topic = self.input("", window, cx);
        let address = cx.new(|cx| TextInput::new(window, cx).placeholder("my-address"));
        cx.subscribe(&address, |this, _, event: &InputEvent, cx| match event {
            InputEvent::Change => this.check_address(cx),
            InputEvent::PressEnter { .. } => this.submit(cx),
            InputEvent::PressEscape => this.close(cx),
            _ => {}
        })
        .detach();
        let founder = cx.new(|cx| TextInput::new(window, cx).placeholder("@username:server"));
        cx.subscribe_in(
            &founder,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    this.edited(cx);
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => this.add_typed_founder(window, cx),
                InputEvent::PressEscape => this.close(cx),
                _ => {}
            },
        )
        .detach();
        name.focus_handle(cx).focus(window, cx);
        self.show(
            Dialog::Create(Box::new(CreateForm {
                kind,
                type_fixed,
                name,
                topic,
                address,
                founder,
                picked: None,
                encrypted: true,
                knock: false,
                federate: true,
                advanced: false,
                versions: RoomVersions::default(),
                version: None,
                founders: Vec::new(),
                address_state: Address::Unknown,
                address_serial: 0,
                in_space: space.is_some(),
                fixed_space: space.is_some(),
                space,
            })),
            cx,
        );

        let request = self.state.read(cx).core().room_versions();
        let generation = self.generation;
        cx.spawn(async move |this, cx| {
            // Without an answer the server's default is used.
            let Ok(versions) = request.await else {
                return;
            };
            this.update(cx, |this, cx| {
                if this.generation == generation {
                    this.edit_form(cx, |form| form.versions = versions);
                }
            })
            .ok();
        })
        .detach();
    }

    fn edit_form(&mut self, cx: &mut Context<Self>, edit: impl FnOnce(&mut CreateForm)) {
        if let Some(Dialog::Create(form)) = &mut self.dialog {
            edit(form);
            cx.notify();
        }
    }

    /// Asks whether the address is free once the typing pauses.
    fn check_address(&mut self, cx: &mut Context<Self>) {
        let Some(Dialog::Create(form)) = &mut self.dialog else {
            return;
        };
        let typed = address_text(form.address.read(cx).value());
        form.address_serial += 1;
        let serial = form.address_serial;
        form.address_state = if typed.is_empty() {
            Address::Unknown
        } else {
            Address::Checking
        };
        self.error = None;
        cx.notify();
        if typed.is_empty() {
            return;
        }
        let generation = self.generation;
        let core = self.state.read(cx).core().clone();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(ADDRESS_DELAY).await;
            let current = this.update(cx, |this, _| {
                this.generation == generation
                    && matches!(&this.dialog, Some(Dialog::Create(f)) if f.address_serial == serial)
            });
            if !current.unwrap_or(false) {
                return;
            }
            let state = match core.alias_available(typed).await {
                Ok(true) => Address::Free,
                Ok(false) => Address::Taken,
                Err(err) => {
                    tracing::debug!("checking an address failed: {err:#}");
                    Address::Unknown
                }
            };
            this.update(cx, |this, cx| {
                if this.generation == generation {
                    this.edit_form(cx, |form| {
                        if form.address_serial == serial {
                            form.address_state = state;
                        }
                    });
                }
            })
            .ok();
        })
        .detach();
    }

    fn add_founder(&mut self, user_id: String, window: &mut Window, cx: &mut Context<Self>) {
        let own = self.state.read(cx).own_user_id().map(str::to_owned);
        let Some(Dialog::Create(form)) = &mut self.dialog else {
            return;
        };
        if own.as_deref() != Some(&user_id) && !form.founders.contains(&user_id) {
            form.founders.push(user_id);
        }
        let input = form.founder.clone();
        input.update(cx, |input, cx| input.set_value("", window, cx));
        cx.notify();
    }

    fn add_typed_founder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Dialog::Create(form)) = &self.dialog else {
            return;
        };
        let typed = form.founder.read(cx).value().trim().to_owned();
        if rail::looks_like_user_id(&typed) {
            self.add_founder(typed, window, cx);
        }
    }

    pub(super) fn create(&mut self, cx: &mut Context<Self>) {
        let Some(Dialog::Create(form)) = &self.dialog else {
            return;
        };
        let kind = form.kind;
        let access = form.access();
        let name = form.name.read(cx).value().trim().to_owned();
        if let Some(refusal) = refusal(kind, &name, access, form.address_state) {
            self.fail(refusal, cx);
            return;
        }
        let version = form.version();
        let options = CreateOptions {
            knock: form.knock && can_knock(access, version),
            federate: form.federate,
            version: form.version.clone(),
            creators: if creators_supported(version) {
                form.founders.clone()
            } else {
                Vec::new()
            },
        };
        let topic = form.topic.read(cx).value().trim().to_owned();
        let address = address_text(form.address.read(cx).value());
        let space_id = form.space_id().map(str::to_owned);
        let core = self.state.read(cx).core().clone();
        // A sub-space shows up in the lobby it was added from, so stay there.
        let stay = kind == Kind::Space && space_id.is_some();
        let request = if kind == Kind::Space {
            core.create_space(CreateSpaceRequest {
                name,
                topic: Some(topic),
                access,
                address: Some(address),
                parent_id: space_id.clone(),
                options,
            })
        } else {
            core.create_room(NewRoom {
                name,
                topic,
                access,
                alias: address,
                encrypted: form.encrypted,
                space_id: space_id.clone(),
                voice: kind == Kind::VoiceRoom,
                options,
            })
        };
        self.busy = true;
        self.error = None;
        cx.notify();
        let ticket = (!stay).then(|| self.state.update(cx, |state, _| state.ask_for_room()));
        let generation = self.generation;
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                let created = match result {
                    Ok(created) => created,
                    Err(err) => return this.fail(format!("{err:#}"), cx),
                };
                this.close(cx);
                let listed = space_id.filter(|_| created.space_error.is_none());
                if let Some(ticket) = ticket {
                    this.state.update(cx, |state, cx| {
                        // The space lists the room only after the next sync,
                        // so stay on it rather than looking for the room.
                        match listed {
                            Some(space) => {
                                // From a lobby the space can be a sub-space
                                // of the one on the rail.
                                let rail = match &state.rail {
                                    RailSelection::Space(_) => state.rail.clone(),
                                    _ => RailSelection::Space(space),
                                };
                                state.show_asked_room(ticket, rail, created.room_id, cx);
                            }
                            None => state.reveal_asked_room(ticket, created.room_id, cx),
                        }
                    });
                }
                if let Some(error) = created.space_error {
                    let title = if kind == Kind::Space {
                        t!("Space created")
                    } else {
                        t!("Room created")
                    };
                    this.show_error(title, error, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn render_create(
        &self,
        form: &CreateForm,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let kind = form.kind;
        let access = form.access();
        let version = form.version().to_owned();
        let named = !form.name.read(cx).value().trim().is_empty();

        // One child per part, so that Tab scrolls to where it is.
        let mut parts: Vec<AnyElement> = vec![
            field(t!("Name"), form.name.clone(), &theme).into_any_element(),
            field(t!("Topic (Optional)"), form.topic.clone(), &theme).into_any_element(),
        ];
        if !form.type_fixed {
            parts.push(self.type_cards(kind, window, cx));
        }
        parts.push(self.access_cards(form, window, cx));
        if access == RoomAccess::Public {
            parts.push(self.address_field(form, &theme, cx).into_any_element());
        }
        if let Some((_, space)) = &form.space
            && !form.fixed_space
        {
            parts.push(
                self.option(
                    "create-in-space",
                    t!("Add to {{space}}", space = space).into(),
                    t!("Lists the room in this space."),
                    form.in_space,
                    |form, on| form.in_space = on,
                    &theme,
                    cx,
                )
                .into_any_element(),
            );
        }
        if kind != Kind::Space && access != RoomAccess::Public {
            parts.push(
                self.option(
                    "create-encrypted",
                    t!("End-to-End Encryption").into(),
                    t!("Can't be turned off once the room exists."),
                    form.encrypted,
                    |form, on| form.encrypted = on,
                    &theme,
                    cx,
                )
                .into_any_element(),
            );
        }
        let advanced = form.advanced;
        parts.push(
            h_flex()
                .child(
                    Button::new("create-advanced", t!("Advanced Options"))
                        .ghost()
                        .before(icon(
                            if advanced {
                                Icon::ChevronTop
                            } else {
                                Icon::ChevronBottom
                            },
                            px(14.),
                        ))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.edit_form(cx, |form| form.advanced = !form.advanced)
                        })),
                )
                .into_any_element(),
        );
        if advanced {
            if creators_supported(&version) {
                parts.push(self.founders_card(form, &theme, cx).into_any_element());
            }
            if can_knock(access, &version) {
                let text = if kind == Kind::Space {
                    t!("Anyone can send request to join this space.")
                } else {
                    t!("Anyone can send request to join this room.")
                };
                parts.push(
                    self.option(
                        "create-knock",
                        t!("Knock to Join").into(),
                        text,
                        form.knock,
                        |form, on| form.knock = on,
                        &theme,
                        cx,
                    )
                    .into_any_element(),
                );
            }
            parts.push(
                self.option(
                    "create-federate",
                    t!("Allow Federation").into(),
                    t!("Users from other servers can join."),
                    form.federate,
                    |form, on| form.federate = on,
                    &theme,
                    cx,
                )
                .into_any_element(),
            );
            if !form.versions.available.is_empty() {
                parts.push(self.version_card(form, &theme, cx).into_any_element());
            }
        }

        self.modal(title(kind).into(), action(kind), named, cx)
            .width(px(520.))
            .children(parts)
            .error(self.error.clone())
            .into_any_element()
    }

    fn type_cards(&self, kind: Kind, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        const TYPES: [Kind; 2] = [Kind::ChatRoom, Kind::VoiceRoom];
        let choices = vec![
            Choice {
                glyph: Icon::Hash,
                title: t!("Chat Room"),
                text: t!("Messages, photos, and videos."),
            },
            Choice {
                glyph: Icon::VolumeHigh,
                title: t!("Voice Room"),
                text: t!("Live audio and video conversations."),
            },
        ];
        let selected = TYPES.iter().position(|t| *t == kind).unwrap_or(0);
        let view = cx.weak_entity();
        let cards = radio_cards(
            "create-type",
            choices,
            selected,
            move |ix, _, cx| {
                view.update(cx, |this, cx| {
                    this.edit_form(cx, |form| form.kind = TYPES[ix])
                })
                .ok();
            },
            window,
            cx,
        );
        field(t!("Type"), cards, &cx.theme().clone()).into_any_element()
    }

    fn access_cards(
        &self,
        form: &CreateForm,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let offered = form.choices();
        let access = form.access();
        let choices = offered
            .iter()
            .map(|choice| {
                let (title, text) = access_text(*choice);
                Choice {
                    glyph: access_icon(form.kind, *choice),
                    title: diddy_i18n::text(title),
                    text: diddy_i18n::text(text),
                }
            })
            .collect();
        let selected = offered.iter().position(|c| *c == access).unwrap_or(0);
        let view = cx.weak_entity();
        let cards = radio_cards(
            "create-access",
            choices,
            selected,
            move |ix, _, cx| {
                let choice = offered[ix];
                view.update(cx, |this, cx| {
                    this.edit_form(cx, |form| form.picked = Some(choice))
                })
                .ok();
            },
            window,
            cx,
        );
        field(t!("Access"), cards, &cx.theme().clone()).into_any_element()
    }

    fn address_field(&self, form: &CreateForm, theme: &Theme, cx: &mut Context<Self>) -> Div {
        let server = self
            .state
            .read(cx)
            .own_user_id()
            .and_then(|id| id.split_once(':'))
            .map(|(_, server)| server.to_owned())
            .unwrap_or_default();
        let note = match form.address_state {
            Address::Unknown => (
                t!("Pick a unique address to make it discoverable."),
                theme.muted_foreground,
            ),
            Address::Checking => (t!("Checking…"), theme.muted_foreground),
            Address::Free => (t!("This address is available."), theme.success),
            Address::Taken => (diddy_i18n::text(ADDRESS_TAKEN), theme.danger),
        };
        field(
            t!("Address (Optional)"),
            v_flex()
                .gap(px(4.))
                .child(
                    h_flex()
                        .gap(px(8.))
                        .child(div().flex_1().min_w_0().child(form.address.clone()))
                        .child(
                            div()
                                .max_w(px(160.))
                                .truncate()
                                .text_color(theme.muted_foreground)
                                .child(format!(":{server}")),
                        ),
                )
                .child(
                    div()
                        .text_size(fs(font_size::CAPTION))
                        .text_color(note.1)
                        .child(note.0),
                ),
            theme,
        )
    }

    /// A row with a switch of the form.
    #[allow(clippy::too_many_arguments)]
    fn option(
        &self,
        id: &'static str,
        title: SharedString,
        text: &'static str,
        on: bool,
        change: fn(&mut CreateForm, bool),
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Div {
        let view = cx.weak_entity();
        switch_row(
            id,
            title,
            text,
            on,
            move |on, _, cx| {
                view.update(cx, |this, cx| {
                    this.edit_form(cx, |form| change(form, on));
                })
                .ok();
            },
            theme,
        )
    }

    fn founders_card(&self, form: &CreateForm, theme: &Theme, cx: &mut Context<Self>) -> Div {
        let state = self.state.read(cx);
        let own = state.own_user_id().unwrap_or_default().to_owned();
        let typed = form.founder.read(cx).value().to_owned();
        let suggestions = founder_suggestions(&state.rooms, &typed, &form.founders);
        let chip = |id: SharedString, text: String| {
            h_flex()
                .id(id)
                .gap(px(4.))
                .px(px(10.))
                .min_h(fs(28.))
                .when(theme.cell.is_some(), |el| {
                    el.min_h(px(crate::phone_model::TOUCH_TARGET))
                        .max_w_full()
                        .text_size(fs(14.))
                })
                .rounded_full()
                .when(theme.cell.is_none(), |el| {
                    el.text_size(fs(font_size::CAPTION))
                })
                .child(div().min_w_0().truncate().child(text))
        };
        let picked: Vec<_> = form
            .founders
            .iter()
            .map(|founder| {
                let remove = founder.clone();
                let id = SharedString::from(format!("create-founder-{founder}"));
                focus::control(chip(id, founder.clone()).bg(theme.secondary), theme)
                    .cursor_pointer()
                    .child(icon(Icon::Cross, px(12.)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.edit_form(cx, |form| form.founders.retain(|id| *id != remove))
                    }))
            })
            .collect();
        let suggested: Vec<_> = suggestions
            .into_iter()
            .map(|user_id| {
                let add = user_id.clone();
                let hover = theme.list_hover;
                let row = h_flex()
                    .id(SharedString::from(format!("create-suggest-{user_id}")))
                    .px(px(8.))
                    .min_h(fs(28.))
                    .when(theme.cell.is_some(), |el| {
                        el.min_h(px(crate::phone_model::TOUCH_TARGET))
                            .max_w_full()
                            .text_size(fs(14.))
                    })
                    .rounded(radius::CONTROL)
                    .when(theme.cell.is_none(), |el| {
                        el.text_size(fs(font_size::CAPTION))
                    })
                    .child(div().min_w_0().truncate().child(user_id));
                focus::control(row, theme)
                    .cursor_pointer()
                    .hover(move |el| el.bg(hover))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.add_founder(add.clone(), window, cx)
                    }))
            })
            .collect();
        let valid = rail::looks_like_user_id(typed.trim());
        card(theme)
            .child(div().font_weight(FontWeight::MEDIUM).child(t!("Founders")))
            .child(
                div()
                    .text_size(fs(font_size::CAPTION))
                    .text_color(theme.muted_foreground)
                    .child(t!(
                        "Special privileged users can be assigned during creation. These users \
                         have elevated control and can only be modified during an upgrade."
                    )),
            )
            .child(
                h_flex()
                    .flex_wrap()
                    .gap(px(4.))
                    .child(chip("create-founder-own".into(), own).bg(theme.primary_container))
                    .children(picked),
            )
            .child(
                h_flex()
                    .gap(px(8.))
                    .child(div().flex_1().min_w_0().child(form.founder.clone()))
                    .child(
                        Button::new("create-founder-add", t!("Add"))
                            .secondary()
                            .disabled(!valid)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.add_typed_founder(window, cx)
                            })),
                    ),
            )
            .children(suggested)
    }

    fn version_card(&self, form: &CreateForm, theme: &Theme, cx: &mut Context<Self>) -> Div {
        let current = form.version().to_owned();
        let chips: Vec<_> = form
            .versions
            .available
            .iter()
            .map(|version| {
                let selected = *version == current;
                let pick = version.clone();
                let chip = h_flex()
                    .id(SharedString::from(format!("create-version-{version}")))
                    .justify_center()
                    .px(px(10.))
                    .min_w(px(32.))
                    .min_h(fs(28.))
                    .when(theme.cell.is_some(), |el| {
                        el.min_h(px(crate::phone_model::TOUCH_TARGET))
                            .max_w_full()
                            .text_size(fs(14.))
                    })
                    .rounded(radius::SMALL)
                    .border_1()
                    .border_color(if selected {
                        theme.primary
                    } else {
                        theme.surface_variant_line
                    })
                    .when(theme.cell.is_none(), |el| {
                        el.text_size(fs(font_size::CAPTION))
                    })
                    .when(theme.cell.is_some(), |el| {
                        el.min_w(px(crate::phone_model::TOUCH_TARGET))
                            .rounded(px(12.))
                    })
                    .child(version.clone());
                focus::control(chip, theme)
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let pick = pick.clone();
                        this.edit_form(cx, |form| {
                            // The default stays "whatever the server says".
                            form.version = (pick != form.versions.default).then_some(pick);
                        })
                    }))
            })
            .collect();
        card(theme)
            .child(div().font_weight(FontWeight::MEDIUM).child(t!("Version")))
            .child(h_flex().flex_wrap().gap(px(4.)).children(chips))
    }
}

fn card(theme: &Theme) -> Div {
    v_flex()
        .flex_none()
        .gap(px(8.))
        .p(px(12.))
        .rounded(radius::ROW)
        .bg(theme.surface_variant)
}
