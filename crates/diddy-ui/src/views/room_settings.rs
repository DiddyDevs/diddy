//! The room settings dialog: name, topic, picture and address under
//! "General", encryption, joining, history and calls under "Security".
//! Controls the user may not use stay visible, disabled, with the reason below.

use diddy_core::{
    CoreEvent, HistorySetting, JoinRuleSetting, RoomChange, RoomSetting, RoomSettings,
    RoomSettingsWatch,
};
use gpui::prelude::*;
use gpui::{
    AnyElement, ClipboardItem, Context, Entity, EventEmitter, Focusable, FontWeight,
    PathPromptOptions, SharedString, Window, div, px,
};

use crate::components::{
    Avatar, Button, InputEvent, Modal, SegmentedControl, Spinner, TextInput, Toggle, h_flex, v_flex,
};
use crate::state::AppState;
use crate::theme::{ActiveTheme as _, Theme};

pub enum RoomSettingsEvent {
    Close,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tab {
    General,
    Security,
}

const TABS: [Tab; 2] = [Tab::General, Tab::Security];

pub struct RoomSettingsDialog {
    state: Entity<AppState>,
    room_id: String,
    /// `None` until the core has loaded them.
    settings: Option<RoomSettings>,
    tab: Tab,
    name: Entity<TextInput>,
    topic: Entity<TextInput>,
    address: Entity<TextInput>,
    /// The change being sent; one at a time.
    busy: Option<RoomSetting>,
    /// Text fields whose next server value replaces what was typed, because
    /// the server may write it differently (`lounge` → `#lounge:server`).
    saving: Vec<RoomSetting>,
    error: Option<SharedString>,
    /// Encryption cannot be undone, so it takes a second click.
    confirm_encryption: bool,
    copied: bool,
    /// Stops the updates when the dialog goes.
    _watch: RoomSettingsWatch,
}

impl EventEmitter<RoomSettingsEvent> for RoomSettingsDialog {}

impl RoomSettingsDialog {
    pub fn new(room_id: String, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let state = AppState::global(cx);
        cx.subscribe_in(&state, window, |this, _, event: &CoreEvent, window, cx| {
            if let CoreEvent::RoomSettings(settings) = event
                && settings.room_id == this.room_id
            {
                this.apply(settings.clone(), window, cx);
            }
        })
        .detach();

        let name = Self::input(RoomSetting::Name, "Room name", window, cx);
        let topic = Self::input(RoomSetting::Topic, "What is this room about?", window, cx);
        let address = Self::input(RoomSetting::CanonicalAlias, "#name:example.org", window, cx);
        name.focus_handle(cx).focus(window, cx);

        let watch = state.read(cx).core().watch_room_settings(room_id.clone());
        Self {
            state,
            room_id,
            settings: None,
            tab: Tab::General,
            name,
            topic,
            address,
            busy: None,
            saving: Vec::new(),
            error: None,
            confirm_encryption: false,
            copied: false,
            _watch: watch,
        }
    }

    pub fn room_id(&self) -> &str {
        &self.room_id
    }

    fn input(
        setting: RoomSetting,
        placeholder: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<TextInput> {
        let input = cx.new(|cx| TextInput::new(window, cx).placeholder(placeholder));
        cx.subscribe(&input, move |this, _, event: &InputEvent, cx| match event {
            InputEvent::PressEnter { .. } => this.save_text(setting, cx),
            // The Save button depends on the text.
            InputEvent::Change => cx.notify(),
            _ => {}
        })
        .detach();
        input
    }

    /// Takes new values from the server without overwriting unsaved typing.
    fn apply(&mut self, new: RoomSettings, window: &mut Window, cx: &mut Context<Self>) {
        let old = self.settings.take();
        for setting in [
            RoomSetting::Name,
            RoomSetting::Topic,
            RoomSetting::CanonicalAlias,
        ] {
            let Some(input) = self.text_input(setting).cloned() else {
                continue;
            };
            let previous = old.as_ref().map(|old| field_value(old, setting));
            let next = field_value(&new, setting);
            let saved = self.saving.contains(&setting) && previous.as_ref() != Some(&next);
            if saved || is_untouched(input.read(cx).value(), previous.as_deref()) {
                input.update(cx, |input, cx| input.set_value(next, window, cx));
            }
            if saved {
                self.saving.retain(|saving| *saving != setting);
            }
        }
        self.settings = Some(new);
        cx.notify();
    }

    fn text_input(&self, setting: RoomSetting) -> Option<&Entity<TextInput>> {
        match setting {
            RoomSetting::Name => Some(&self.name),
            RoomSetting::Topic => Some(&self.topic),
            RoomSetting::CanonicalAlias => Some(&self.address),
            _ => None,
        }
    }

    /// Saves a text field, if it differs and may be changed.
    fn save_text(&mut self, setting: RoomSetting, cx: &mut Context<Self>) {
        let (Some(settings), Some(input)) = (&self.settings, self.text_input(setting)) else {
            return;
        };
        let value = input.read(cx).value().trim().to_owned();
        if settings.access.denial(setting).is_some()
            || value == field_value(settings, setting).trim()
            || self.busy.is_some()
        {
            return;
        }
        let change = match setting {
            RoomSetting::Name => RoomChange::Name(value),
            RoomSetting::Topic => RoomChange::Topic(value),
            _ => RoomChange::CanonicalAlias(value),
        };
        self.saving.push(setting);
        self.change(change, cx);
    }

    fn change(&mut self, change: RoomChange, cx: &mut Context<Self>) {
        if self.busy.is_some() {
            return;
        }
        let setting = change.setting();
        self.busy = Some(setting);
        self.error = None;
        let request = self
            .state
            .read(cx)
            .core()
            .change_room(self.room_id.clone(), change);
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| {
                this.busy = None;
                if let Err(err) = result {
                    this.saving.retain(|saving| *saving != setting);
                    this.error = Some(format!("{err:#}").into());
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn pick_avatar(&mut self, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Choose picture".into()),
        });
        cx.spawn(async move |this, cx| {
            let result = picked.await;
            this.update(cx, |this, cx| match result {
                Ok(Ok(Some(paths))) => {
                    if let Some(path) = paths.into_iter().next() {
                        this.change(RoomChange::Avatar(path), cx);
                    }
                }
                Ok(Err(err)) => {
                    this.error = Some(format!("Could not open the file dialog: {err:#}").into());
                    cx.notify();
                }
                _ => {}
            })
            .ok();
        })
        .detach();
    }

    fn general(
        &self,
        theme: &Theme,
        settings: &RoomSettings,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let avatar_denial = settings.access.denial(RoomSetting::Avatar);
        let locked = avatar_denial.is_some() || self.busy.is_some();
        let avatar = v_flex()
            .gap_1()
            .child(
                h_flex()
                    .gap_3()
                    .child(
                        Avatar::new(settings.display_name.clone())
                            .image(settings.avatar_url.clone())
                            .size(px(56.)),
                    )
                    .child(
                        Button::new("room-avatar-change", "Change picture…")
                            .loading(self.busy == Some(RoomSetting::Avatar))
                            .disabled(locked)
                            .on_click(cx.listener(|this, _, _, cx| this.pick_avatar(cx))),
                    )
                    .when(settings.avatar_url.is_some(), |el| {
                        el.child(
                            Button::new("room-avatar-remove", "Remove")
                                .disabled(locked)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.change(RoomChange::RemoveAvatar, cx)
                                })),
                        )
                    }),
            )
            .children(avatar_denial.map(|reason| hint(theme, reason)));

        let room_id = settings.room_id.clone();
        let id = v_flex().gap_1().child(label("Room ID")).child(
            h_flex()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_color(theme.muted_foreground)
                        .child(settings.room_id.clone()),
                )
                .child(
                    Button::new("room-id-copy", if self.copied { "Copied" } else { "Copy" })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(room_id.clone()));
                            this.copied = true;
                            cx.notify();
                        })),
                ),
        );

        v_flex()
            .gap_4()
            .child(avatar)
            .child(self.text_field(theme, settings, RoomSetting::Name, "Name", None, cx))
            .child(self.text_field(theme, settings, RoomSetting::Topic, "Topic", None, cx))
            .child(self.text_field(
                theme,
                settings,
                RoomSetting::CanonicalAlias,
                "Main address",
                Some("People can find the room by this address. Leave it empty for none."),
                cx,
            ))
            .child(id)
            .into_any_element()
    }

    /// A text field with its Save button, or plain text and the reason if the
    /// user may not change it.
    fn text_field(
        &self,
        theme: &Theme,
        settings: &RoomSettings,
        setting: RoomSetting,
        title: &'static str,
        description: Option<&'static str>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let current = field_value(settings, setting);
        let control = match (settings.access.denial(setting), self.text_input(setting)) {
            (None, Some(input)) => {
                let changed = input.read(cx).value().trim() != current.trim();
                h_flex()
                    .gap_2()
                    .child(div().flex_1().min_w_0().child(input.clone()))
                    .child(
                        Button::new(("room-save", setting as usize), "Save")
                            .primary()
                            .loading(self.busy == Some(setting))
                            .disabled(!changed || self.busy.is_some())
                            .on_click(
                                cx.listener(move |this, _, _, cx| this.save_text(setting, cx)),
                            ),
                    )
                    .into_any_element()
            }
            (reason, _) => v_flex()
                .gap_1()
                .child(
                    div()
                        .px_2()
                        .py_1()
                        .rounded_md()
                        .border_1()
                        .border_color(theme.border)
                        .text_color(theme.muted_foreground)
                        .child(if current.is_empty() {
                            "Not set".to_owned()
                        } else {
                            current
                        }),
                )
                .children(reason.map(|reason| hint(theme, reason)))
                .into_any_element(),
        };
        v_flex()
            .gap_1()
            .child(label(title))
            .child(control)
            .children(description.map(|text| hint(theme, text)))
    }

    fn security(
        &self,
        theme: &Theme,
        settings: &RoomSettings,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        v_flex()
            .gap_5()
            .child(self.encryption(theme, settings, cx))
            .child(self.join_rule(theme, settings, cx))
            .child(self.history(theme, settings, cx))
            .child(self.calls(theme, settings, cx))
            .into_any_element()
    }

    fn calls(
        &self,
        theme: &Theme,
        settings: &RoomSettings,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let denial = settings.access.denial(RoomSetting::Calls);
        let view = cx.weak_entity();
        let toggle = Toggle::new("room-calls", settings.everybody_may_call)
            .disabled(denial.is_some() || self.busy.is_some())
            .on_change(move |allow, _, cx| {
                view.update(cx, |this, cx| {
                    this.change(RoomChange::EverybodyMayCall(allow), cx)
                })
                .ok();
            });
        v_flex()
            .gap_1()
            .child(label("Calls"))
            .child(
                h_flex()
                    .gap_2()
                    .child(toggle)
                    .child("Allow everybody to call"),
            )
            .child(hint(
                theme,
                if settings.everybody_may_call {
                    "Everybody in the room can start and join calls."
                } else {
                    "Only people with the power level for it can start calls."
                },
            ))
            .children(denial.map(|reason| hint(theme, reason)))
    }

    fn encryption(
        &self,
        theme: &Theme,
        settings: &RoomSettings,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let section = v_flex().gap_1().child(label("Encryption"));
        match settings.encrypted {
            Some(true) => section.child(hint(
                theme,
                "Messages are end-to-end encrypted. This cannot be turned off.",
            )),
            None => section.child(hint(theme, "The server has not said whether it is on.")),
            Some(false) => {
                let denial = settings.access.denial(RoomSetting::Encryption);
                let section = section.child(hint(theme, "Messages are not end-to-end encrypted."));
                if let Some(reason) = denial {
                    section
                        .child(
                            h_flex().child(
                                Button::new("room-encrypt", "Enable encryption").disabled(true),
                            ),
                        )
                        .child(hint(theme, reason))
                } else if self.confirm_encryption || self.busy == Some(RoomSetting::Encryption) {
                    section
                        .child(div().text_color(theme.warning).child(
                            "Encryption cannot be turned off again. New members may not be able \
                             to read older messages, and some bots and bridges stop working.",
                        ))
                        .child(
                            h_flex()
                                .gap_2()
                                .child(
                                    Button::new("room-encrypt-cancel", "Cancel")
                                        .disabled(self.busy.is_some())
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.confirm_encryption = false;
                                            cx.notify();
                                        })),
                                )
                                .child(
                                    Button::new("room-encrypt-confirm", "Enable permanently")
                                        .primary()
                                        .loading(self.busy == Some(RoomSetting::Encryption))
                                        .disabled(self.busy.is_some())
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.confirm_encryption = false;
                                            this.change(RoomChange::EnableEncryption, cx);
                                        })),
                                ),
                        )
                } else {
                    section.child(
                        h_flex().child(
                            Button::new("room-encrypt", "Enable encryption")
                                .primary()
                                .disabled(self.busy.is_some())
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.confirm_encryption = true;
                                    cx.notify();
                                })),
                        ),
                    )
                }
            }
        }
    }

    fn join_rule(
        &self,
        theme: &Theme,
        settings: &RoomSettings,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let options = join_options(settings.knock_supported, settings.join_rule);
        let selected = options
            .iter()
            .position(|option| *option == settings.join_rule)
            .unwrap_or(options.len());
        let denial = settings.access.denial(RoomSetting::JoinRule);
        let view = cx.weak_entity();
        let control = SegmentedControl::new(
            "room-join-rule",
            options
                .iter()
                .map(|rule| join_label(*rule).into())
                .collect(),
            selected,
        )
        .disabled(denial.is_some() || self.busy.is_some())
        .on_select(move |index, _, cx| {
            let rule = options[index];
            view.update(cx, |this, cx| this.change(RoomChange::JoinRule(rule), cx))
                .ok();
        });
        let note = match settings.join_rule {
            JoinRuleSetting::Restricted => Some(
                "Currently members of certain spaces can join. Choosing an option replaces that.",
            ),
            JoinRuleSetting::Other => Some("The current rule is one Diddy does not know."),
            _ => None,
        };
        v_flex()
            .gap_1()
            .child(label("Who can join"))
            .child(control)
            .children(note.map(|note| hint(theme, note)))
            .children(denial.map(|reason| hint(theme, reason)))
    }

    fn history(
        &self,
        theme: &Theme,
        settings: &RoomSettings,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        const OPTIONS: [HistorySetting; 4] = [
            HistorySetting::Shared,
            HistorySetting::Invited,
            HistorySetting::Joined,
            HistorySetting::WorldReadable,
        ];
        let selected = OPTIONS
            .iter()
            .position(|option| *option == settings.history)
            .unwrap_or(OPTIONS.len());
        let denial = settings.access.denial(RoomSetting::HistoryVisibility);
        let view = cx.weak_entity();
        let control = SegmentedControl::new(
            "room-history",
            OPTIONS
                .iter()
                .map(|option| history_label(*option).into())
                .collect(),
            selected,
        )
        .disabled(denial.is_some() || self.busy.is_some())
        .on_select(move |index, _, cx| {
            let history = OPTIONS[index];
            view.update(cx, |this, cx| this.change(RoomChange::History(history), cx))
                .ok();
        });
        v_flex()
            .gap_1()
            .child(label("Who can read the history"))
            .child(control)
            .child(hint(theme, history_description(settings.history)))
            .children(denial.map(|reason| hint(theme, reason)))
    }
}

impl Render for RoomSettingsDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let view = cx.weak_entity();
        let tabs = SegmentedControl::new(
            "room-settings-tab",
            vec!["General".into(), "Security".into()],
            TABS.iter().position(|tab| *tab == self.tab).unwrap_or(0),
        )
        .on_select(move |index, _, cx| {
            view.update(cx, |this, cx| {
                this.tab = TABS[index];
                this.confirm_encryption = false;
                cx.notify();
            })
            .ok();
        });

        let content = match self.settings.clone() {
            None => h_flex()
                .justify_center()
                .p_4()
                .child(Spinner::new())
                .into_any_element(),
            Some(settings) => match self.tab {
                Tab::General => self.general(&theme, &settings, cx),
                Tab::Security => self.security(&theme, &settings, cx),
            },
        };
        let title: SharedString = match &self.settings {
            Some(settings) => format!("Settings of {}", settings.display_name).into(),
            None => "Room settings".into(),
        };

        Modal::new("room-settings", title)
            .width(px(520.))
            .child(h_flex().child(tabs))
            .child(
                // Short enough for the smallest window.
                div()
                    .id("room-settings-body")
                    .max_h(px(260.))
                    .overflow_y_scroll()
                    .child(content),
            )
            .children(
                self.error
                    .clone()
                    .map(|error| div().text_color(theme.danger).child(error)),
            )
            .footer(
                Button::new("room-settings-close", "Close")
                    .ghost()
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(RoomSettingsEvent::Close))),
            )
    }
}

fn label(text: &'static str) -> impl IntoElement {
    div().font_weight(FontWeight::SEMIBOLD).child(text)
}

fn hint(theme: &Theme, text: &str) -> impl IntoElement + use<> {
    div()
        .text_xs()
        .text_color(theme.muted_foreground)
        .child(text.to_owned())
}

/// What a text field shows for the server's value. The fields are one line,
/// so a longer topic is joined up.
fn field_value(settings: &RoomSettings, setting: RoomSetting) -> String {
    match setting {
        RoomSetting::Name => settings.name.clone(),
        RoomSetting::Topic => settings.topic.lines().collect::<Vec<_>>().join(" "),
        RoomSetting::CanonicalAlias => settings.canonical_alias.clone().unwrap_or_default(),
        _ => String::new(),
    }
}

/// Whether a field still shows what the server last said (or nothing was
/// loaded yet), so a newer value may replace it.
fn is_untouched(typed: &str, previous: Option<&str>) -> bool {
    previous.is_none_or(|previous| typed.trim() == previous.trim())
}

/// "Ask to join" needs a room version that knows it, unless it is already set.
fn join_options(knock_supported: bool, current: JoinRuleSetting) -> Vec<JoinRuleSetting> {
    let mut options = vec![JoinRuleSetting::Invite];
    if knock_supported || current == JoinRuleSetting::Knock {
        options.push(JoinRuleSetting::Knock);
    }
    options.push(JoinRuleSetting::Public);
    options
}

fn join_label(rule: JoinRuleSetting) -> &'static str {
    match rule {
        JoinRuleSetting::Invite => "Invite only",
        JoinRuleSetting::Knock => "Ask to join",
        JoinRuleSetting::Public => "Anyone",
        JoinRuleSetting::Restricted => "Space members",
        JoinRuleSetting::Other => "Other",
    }
}

fn history_label(history: HistorySetting) -> &'static str {
    match history {
        HistorySetting::Shared => "Full history",
        HistorySetting::Invited => "Since invite",
        HistorySetting::Joined => "Since joining",
        HistorySetting::WorldReadable => "Anyone",
        HistorySetting::Other => "Other",
    }
}

fn history_description(history: HistorySetting) -> &'static str {
    match history {
        HistorySetting::Shared => "Members can read everything, also from before they joined.",
        HistorySetting::Invited => "Members can read what was sent since they were invited.",
        HistorySetting::Joined => "Members can read what was sent since they joined.",
        HistorySetting::WorldReadable => "Anyone can read the history, without joining.",
        HistorySetting::Other => "The current setting is one Diddy does not know.",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typing_is_not_overwritten_by_updates() {
        assert!(is_untouched("", None));
        assert!(is_untouched("Lounge", Some("Lounge")));
        assert!(is_untouched("Lounge ", Some("Lounge")));
        assert!(!is_untouched("Lounge 2", Some("Lounge")));
    }

    #[test]
    fn asking_to_join_is_offered_only_where_it_works() {
        use JoinRuleSetting::{Invite, Knock, Public};
        assert_eq!(join_options(true, Invite), [Invite, Knock, Public]);
        assert_eq!(join_options(false, Public), [Invite, Public]);
        assert_eq!(join_options(false, Knock), [Invite, Knock, Public]);
    }
}
