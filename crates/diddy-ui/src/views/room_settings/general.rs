//! The "General" page: the room's picture, name and topic under "Profile",
//! how it notifies under "Notifications", joining, history, encryption, the
//! directory and calls under "Options", then the addresses (see
//! [`super::addresses`]) and the room ID. [`super::pages::general_parts`]
//! says which of them a room, a space or a direct chat shows.
//! Controls the user may not use stay visible, disabled, with the reason
//! below.

use diddy_core::retention::{self, Retention};
use diddy_core::{
    HistorySetting, JoinRuleSetting, NotificationLevel, RoomChange, RoomSetting, RoomSettings,
};
use gpui::prelude::*;
use gpui::{
    AnyElement, App, ClipboardItem, Context, Entity, FontWeight, PathPromptOptions, SharedString,
    Window, div, px,
};

use super::addresses::AddressesState;
use super::pages::{GeneralPart, RoomKind, general_parts};
use super::{Partner, RoomSettingsDialog};
use crate::components::{InputEvent, Modal, Spinner, TextInput, h_flex, v_flex};
use crate::native::FieldKind;
use crate::theme::ActiveTheme as _;
use crate::views::room_menu::mode_label;
use crate::views::settings::kit::{self, Tone, button, disabled_button, fs};

/// What the page keeps between renders.
pub(super) struct GeneralState {
    name: Entity<TextInput>,
    topic: Entity<TextInput>,
    /// Text fields whose next server value replaces what was typed, because
    /// the server may write it differently.
    saving: Vec<RoomSetting>,
    pub(super) addresses: AddressesState,
    /// Encryption cannot be undone, so it takes a second click, in a dialog.
    pub(super) confirm_encryption: bool,
    /// The limit asked about, since a server cannot bring back what it
    /// deleted.
    pub(super) confirm_retention: Option<u64>,
    copied: bool,
    directory: DirectoryListing,
    /// Whether a new notification mode is being sent.
    changing_notifications: bool,
}

/// Whether the public directory lists the room, which the server is asked
/// when the sheet opens.
#[derive(Clone)]
enum DirectoryListing {
    Loading,
    Known(bool),
    Failed(SharedString),
}

impl GeneralState {
    pub(super) fn new(window: &mut Window, cx: &mut Context<RoomSettingsDialog>) -> Self {
        Self {
            name: input(RoomSetting::Name, diddy_i18n::t!("Room name"), window, cx),
            topic: input(
                RoomSetting::Topic,
                diddy_i18n::t!("What is this room about?"),
                window,
                cx,
            ),
            saving: Vec::new(),
            addresses: AddressesState::new(window, cx),
            confirm_encryption: false,
            confirm_retention: None,
            copied: false,
            directory: DirectoryListing::Loading,
            changing_notifications: false,
        }
    }

    /// Takes new values from the server without overwriting unsaved typing.
    pub(super) fn apply(
        &mut self,
        old: Option<&RoomSettings>,
        new: &RoomSettings,
        window: &mut Window,
        cx: &mut Context<RoomSettingsDialog>,
    ) {
        for setting in [RoomSetting::Name, RoomSetting::Topic] {
            let Some(input) = self.text_input(setting).cloned() else {
                continue;
            };
            let previous = old.map(|old| field_value(old, setting));
            let next = field_value(new, setting);
            let saved = self.saving.contains(&setting) && previous.as_ref() != Some(&next);
            if saved || is_untouched(input.read(cx).value(), previous.as_deref()) {
                input.update(cx, |input, cx| input.set_value(next, window, cx));
            }
            if saved {
                self.saving.retain(|saving| *saving != setting);
            }
        }
    }

    /// The server refused the change, so what was typed stays.
    pub(super) fn change_failed(&mut self, setting: RoomSetting) {
        self.saving.retain(|saving| *saving != setting);
    }

    fn text_input(&self, setting: RoomSetting) -> Option<&Entity<TextInput>> {
        match setting {
            RoomSetting::Name => Some(&self.name),
            RoomSetting::Topic => Some(&self.topic),
            _ => None,
        }
    }
}

fn input(
    setting: RoomSetting,
    placeholder: &'static str,
    window: &mut Window,
    cx: &mut Context<RoomSettingsDialog>,
) -> Entity<TextInput> {
    let input = cx.new(|cx| {
        TextInput::new(window, cx)
            .kind(FieldKind::Prose)
            .placeholder(placeholder)
            .bare(true)
            .text_size(13.)
    });
    cx.subscribe(&input, move |this, _, event: &InputEvent, cx| match event {
        InputEvent::PressEnter { .. } => this.save_text(setting, cx),
        // The Save button depends on the text.
        InputEvent::Change => cx.notify(),
        _ => {}
    })
    .detach();
    input
}

impl RoomSettingsDialog {
    pub(super) fn general_page(
        &mut self,
        settings: &RoomSettings,
        kind: RoomKind,
        partner: Option<&Partner>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let is_space = kind == RoomKind::Space;
        let mut sections: Vec<Section> = Vec::new();
        for part in general_parts(kind) {
            let rows = match part {
                GeneralPart::Profile => vec![
                    self.picture_row(settings, cx),
                    self.text_row(settings, RoomSetting::Name, diddy_i18n::t!("Name"), cx),
                    self.text_row(settings, RoomSetting::Topic, diddy_i18n::t!("Topic"), cx),
                ],
                // Without a known partner (the room list has not caught up
                // yet) the header waits rather than show an empty name.
                GeneralPart::Partner => match partner {
                    Some(partner) => vec![partner_row(partner, cx)],
                    None => Vec::new(),
                },
                GeneralPart::Notifications => vec![self.notifications_row(window, cx)],
                GeneralPart::JoinRule => vec![self.join_rule_row(settings, is_space, window, cx)],
                GeneralPart::History => vec![self.history_row(settings, window, cx)],
                GeneralPart::Retention => vec![self.retention_row(settings, window, cx)],
                GeneralPart::Encryption => vec![self.encryption_row(settings, cx)],
                GeneralPart::Directory => vec![self.directory_row(settings, is_space, cx)],
                GeneralPart::Calls => vec![self.calls_row(settings, cx)],
                GeneralPart::Addresses => {
                    // A section of its own, with its own heading and controls.
                    sections.push(Section::Whole(self.addresses_section(settings, cx)));
                    continue;
                }
                GeneralPart::RoomId => vec![self.id_row(settings, cx)],
                GeneralPart::Upgrade => vec![self.upgrade_row(settings, is_space, cx)],
            };
            push_rows(&mut sections, part.section(), rows);
        }
        sections
            .into_iter()
            .filter_map(|section| match section {
                Section::Card(_, rows) if rows.is_empty() => None,
                Section::Card(title, rows) => Some(kit::section(title, vec![kit::card(cx, rows)])),
                Section::Whole(element) => Some(element),
            })
            .collect()
    }

    pub(super) fn load_directory_listing(&mut self, cx: &mut Context<Self>) {
        self.general.directory = DirectoryListing::Loading;
        let request = self
            .state
            .read(cx)
            .core()
            .directory_listing(self.room_id.clone());
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| {
                this.general.directory = match result {
                    Ok(listed) => DirectoryListing::Known(listed),
                    Err(err) => DirectoryListing::Failed(format!("{err:#}").into()),
                };
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn set_notification_level(&mut self, level: NotificationLevel, cx: &mut Context<Self>) {
        self.general.changing_notifications = true;
        self.error = None;
        let request = self
            .state
            .read(cx)
            .core()
            .set_room_notification_level(self.room_id.clone(), level);
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| {
                this.general.changing_notifications = false;
                if let Err(err) = result {
                    this.error = Some(format!("{err:#}").into());
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn notifications_row(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let current = self
            .state
            .read(cx)
            .rooms
            .iter()
            .find(|room| room.id == self.room_id)
            .map(|room| room.notification_level)
            .unwrap_or_default();
        let control = if self.general.changing_notifications {
            disabled_button(
                cx,
                "room-notifications",
                diddy_i18n::t!("Saving…"),
                Tone::Secondary,
            )
            .into_any_element()
        } else {
            let labels: Vec<SharedString> = NotificationLevel::ALL
                .into_iter()
                .map(|level| mode_label(level).into())
                .collect();
            let selected = NotificationLevel::ALL
                .iter()
                .position(|level| *level == current)
                .unwrap_or(0);
            let handler = Self::index_handler(cx, move |this, index, cx| {
                let level = NotificationLevel::ALL[index];
                if level != current {
                    this.set_notification_level(level, cx);
                }
            });
            kit::select(cx, window, "room-notifications", &labels, selected, handler)
        };
        kit::row(
            cx,
            diddy_i18n::t!("Notifications"),
            Some(diddy_i18n::t!("Choose how you are notified for messages in this room.").into()),
            Some(control),
        )
    }

    fn directory_row(
        &self,
        settings: &RoomSettings,
        is_space: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let denial = settings.access.denial(RoomSetting::Directory);
        let mut note = None;
        let mut failure = None;
        let control = match &self.general.directory {
            DirectoryListing::Loading => Some(Spinner::new().into_any_element()),
            DirectoryListing::Known(listed) => {
                let listed = *listed;
                note = directory_note(settings.listable, listed);
                let locked = denial.is_some() || note.is_some() || self.busy.is_some();
                Some(if locked {
                    div()
                        .opacity(0.45)
                        .child(kit::switch(cx, "room-directory", listed, |_, _, _| {}))
                        .into_any_element()
                } else {
                    let view = cx.weak_entity();
                    kit::switch(cx, "room-directory", listed, move |list, _, cx| {
                        view.update(cx, |this, cx| {
                            this.change_then(
                                RoomChange::Directory(list),
                                move |this| {
                                    this.general.directory = DirectoryListing::Known(list);
                                },
                                cx,
                            )
                        })
                        .ok();
                    })
                })
            }
            DirectoryListing::Failed(error) => {
                failure = Some(error.clone());
                Some(
                    button(
                        cx,
                        "room-directory-retry",
                        diddy_i18n::t!("Retry"),
                        Tone::Secondary,
                        cx.listener(|this, _, _, cx| {
                            this.load_directory_listing(cx);
                            cx.notify();
                        }),
                    )
                    .into_any_element(),
                )
            }
        };
        kit::row(
            cx,
            diddy_i18n::t!("Publish to Directory"),
            describe(
                Some(directory_description(is_space)),
                failure.as_deref().into_iter().chain(note).chain(denial),
            ),
            control,
        )
    }

    /// A handler for `kit::select` that runs `change` on this view.
    pub(super) fn index_handler(
        cx: &mut Context<Self>,
        change: impl Fn(&mut Self, usize, &mut Context<Self>) + 'static,
    ) -> impl Fn(usize, &mut Window, &mut App) + 'static {
        let view = cx.weak_entity();
        move |index, _, cx| {
            view.update(cx, |this, cx| change(this, index, cx)).ok();
        }
    }

    /// Saves a text field, if it differs and may be changed.
    fn save_text(&mut self, setting: RoomSetting, cx: &mut Context<Self>) {
        let (Some(settings), Some(input)) = (&self.settings, self.general.text_input(setting))
        else {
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
            _ => RoomChange::Topic(value),
        };
        self.general.saving.push(setting);
        self.change(change, cx);
    }

    fn pick_avatar(&mut self, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(diddy_i18n::t!("Choose picture").into()),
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
                    this.error = Some(
                        diddy_i18n::t!(
                            "Could not open the file dialog: {{error}}",
                            error = format!("{:#}", err)
                        )
                        .into(),
                    );
                    cx.notify();
                }
                _ => {}
            })
            .ok();
        })
        .detach();
    }

    fn picture_row(&self, settings: &RoomSettings, cx: &mut Context<Self>) -> AnyElement {
        let denial = settings.access.denial(RoomSetting::Avatar);
        let locked = denial.is_some() || self.busy.is_some();
        let upload_label = if self.busy == Some(RoomSetting::Avatar) {
            diddy_i18n::t!("Uploading…")
        } else {
            diddy_i18n::t!("Upload")
        };
        let upload = if locked {
            disabled_button(cx, "room-avatar-change", upload_label, Tone::Secondary)
        } else {
            button(
                cx,
                "room-avatar-change",
                upload_label,
                Tone::Secondary,
                cx.listener(|this, _, _, cx| this.pick_avatar(cx)),
            )
        };
        let remove = settings.avatar_url.is_some().then(|| {
            if locked {
                disabled_button(
                    cx,
                    "room-avatar-remove",
                    diddy_i18n::t!("Remove"),
                    Tone::CriticalSoft,
                )
            } else {
                button(
                    cx,
                    "room-avatar-remove",
                    diddy_i18n::t!("Remove"),
                    Tone::CriticalSoft,
                    cx.listener(|this, _, _, cx| this.change(RoomChange::RemoveAvatar, cx)),
                )
            }
        });
        let avatar = crate::components::Avatar::new(settings.display_name.clone())
            .seed(settings.room_id.clone())
            .image(settings.avatar_url.clone())
            .tinted()
            .radius(px(12.))
            .size(px(56.));
        kit::row_between(
            cx,
            Some(avatar.into_any_element()),
            diddy_i18n::t!("Picture"),
            denial.map(|reason| reason.to_owned().into()),
            Some(
                h_flex()
                    .gap(px(8.))
                    .children(remove)
                    .child(upload)
                    .into_any_element(),
            ),
        )
    }

    /// A text field with its Save button, or plain text and the reason if the
    /// user may not change it.
    fn text_row(
        &self,
        settings: &RoomSettings,
        setting: RoomSetting,
        title: &'static str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let current = field_value(settings, setting);
        let denial = settings.access.denial(setting);
        let control = match (denial, self.general.text_input(setting)) {
            (None, Some(input)) => {
                let changed = input.read(cx).value().trim() != current.trim();
                let id = ("room-save", setting as usize);
                let label = if self.busy == Some(setting) {
                    diddy_i18n::t!("Saving…")
                } else {
                    diddy_i18n::t!("Save")
                };
                let save = if changed && self.busy.is_none() {
                    button(
                        cx,
                        id,
                        label,
                        Tone::Primary,
                        cx.listener(move |this, _, _, cx| this.save_text(setting, cx)),
                    )
                } else {
                    disabled_button(cx, id, label, Tone::Secondary)
                };
                h_flex()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(kit::field(cx, input.clone())),
                    )
                    .child(save)
                    .into_any_element()
            }
            _ => div()
                .text_size(fs(13.))
                .text_color(cx.theme().muted_foreground)
                .child(if current.is_empty() {
                    diddy_i18n::t!("Not set").to_owned()
                } else {
                    current
                })
                .into_any_element(),
        };
        kit::row_with(cx, title, describe(None, denial), None, control)
    }

    fn join_rule_row(
        &self,
        settings: &RoomSettings,
        is_space: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let current = settings.join_rule;
        let options = join_options(settings.knock_supported, current);
        let selected = options
            .iter()
            .position(|option| *option == current)
            .unwrap_or(0);
        let labels: Vec<SharedString> = options
            .iter()
            .map(|rule| join_label(*rule).into())
            .collect();
        let denial = settings.access.denial(RoomSetting::JoinRule);
        let control = if denial.is_some() || self.busy.is_some() {
            disabled_button(cx, "room-join-rule", join_label(current), Tone::Secondary)
                .into_any_element()
        } else {
            let handler = Self::index_handler(cx, move |this, index, cx| {
                let rule = options[index];
                if rule != current {
                    this.change(RoomChange::JoinRule(rule), cx);
                }
            });
            kit::select(cx, window, "room-join-rule", &labels, selected, handler)
        };
        let (title, description) = join_wording(is_space);
        let note = join_note(current);
        kit::row(
            cx,
            title,
            describe(Some(description), note.into_iter().chain(denial)),
            Some(control),
        )
    }

    fn history_row(
        &self,
        settings: &RoomSettings,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let current = settings.history;
        let options = history_options(current);
        let selected = options
            .iter()
            .position(|option| *option == current)
            .unwrap_or(0);
        let labels: Vec<SharedString> = options
            .iter()
            .map(|option| history_label(*option).into())
            .collect();
        let denial = settings.access.denial(RoomSetting::HistoryVisibility);
        let control = if denial.is_some() || self.busy.is_some() {
            disabled_button(cx, "room-history", history_label(current), Tone::Secondary)
                .into_any_element()
        } else {
            let handler = Self::index_handler(cx, move |this, index, cx| {
                let history = options[index];
                if history != current {
                    this.change(RoomChange::History(history), cx);
                }
            });
            kit::select(cx, window, "room-history", &labels, selected, handler)
        };
        kit::row(
            cx,
            diddy_i18n::t!("Message History Visibility"),
            describe(
                Some(diddy_i18n::t!(
                    "Changes to history visibility apply only to future messages."
                )),
                denial,
            ),
            Some(control),
        )
    }

    fn retention_row(
        &self,
        settings: &RoomSettings,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let title = diddy_i18n::t!("Message Retention");
        let Some(current) = settings.retention else {
            let note = diddy_i18n::t!("The server has not said how long messages are kept.");
            return kit::row(cx, title, describe(Some(note), []), None);
        };
        let options = retention::choices(current);
        let selected = options
            .iter()
            .position(|option| *option == current)
            .unwrap_or(0);
        let labels: Vec<SharedString> = options
            .iter()
            .map(|option| retention_label(*option).into())
            .collect();
        let denial = settings.access.denial(RoomSetting::Retention);
        let control = if denial.is_some() || self.busy.is_some() {
            disabled_button(
                cx,
                "room-retention",
                retention_label(current),
                Tone::Secondary,
            )
            .into_any_element()
        } else {
            let handler = Self::index_handler(cx, move |this, index, cx| {
                let max = match options[index] {
                    next if next == current => return,
                    Retention::Unlimited => None,
                    Retention::Lifetime(ms) => Some(ms),
                    Retention::Unusable => return,
                };
                if retention::shortens(current, max) {
                    this.general.confirm_retention = max;
                    cx.notify();
                } else {
                    this.change(RoomChange::Retention(max), cx);
                }
            });
            kit::select(cx, window, "room-retention", &labels, selected, handler)
        };
        kit::row(
            cx,
            title,
            describe(
                Some(diddy_i18n::t!(
                    "Diddy hides messages older than this, also ones sent before. Whether they are deleted depends on each homeserver and on other people's apps."
                )),
                retention_note(current).into_iter().chain(denial),
            ),
            Some(control),
        )
    }

    /// Asks again before messages expire sooner than they did.
    pub(super) fn retention_dialog(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let max = self.general.confirm_retention?;
        let allowed = self
            .settings
            .as_ref()
            .is_some_and(|settings| settings.access.denial(RoomSetting::Retention).is_none());
        if !allowed {
            return None;
        }
        let theme = cx.theme().clone();
        let cancel = button(
            cx,
            "room-retention-cancel",
            diddy_i18n::t!("Cancel"),
            Tone::Quiet,
            cx.listener(|this, _, _, cx| {
                this.general.confirm_retention = None;
                cx.notify();
            }),
        );
        let confirm = button(
            cx,
            "room-retention-confirm",
            diddy_i18n::t!("Set Limit"),
            Tone::Primary,
            cx.listener(move |this, _, _, cx| {
                this.general.confirm_retention = None;
                this.change(RoomChange::Retention(Some(max)), cx);
                cx.notify();
            }),
        );
        Some(
            Modal::new("room-retention-dialog", diddy_i18n::t!("Message Retention"))
                .width(px(400.))
                .on_escape(cx.listener(|this, _, _, cx| {
                    this.general.confirm_retention = None;
                    cx.notify();
                }))
                .child(
                    v_flex()
                        .gap(px(8.))
                        .child(diddy_i18n::t!(
                            "Keep messages for {{duration}}?",
                            duration = retention::lifetime_label(max)
                        ))
                        .child(div().text_color(theme.muted_foreground).child(
                            diddy_i18n::t!(
                                "This also applies to messages already sent. Homeservers that enforce it delete them for good."
                            ),
                        )),
                )
                .footer(cancel)
                .footer(confirm)
                .into_any_element(),
        )
    }

    fn encryption_row(&self, settings: &RoomSettings, cx: &mut Context<Self>) -> AnyElement {
        let denial = settings.access.denial(RoomSetting::Encryption);
        let control = match settings.encrypted {
            Some(true) => Some(
                div()
                    .px(px(10.))
                    .py(px(4.))
                    .rounded(px(6.))
                    .bg(cx.theme().success.opacity(0.18))
                    .text_color(cx.theme().success)
                    .text_size(fs(12.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(diddy_i18n::t!("Enabled"))
                    .into_any_element(),
            ),
            Some(false) => {
                let busy = self.busy == Some(RoomSetting::Encryption);
                let label = if busy {
                    diddy_i18n::t!("Enabling…")
                } else {
                    diddy_i18n::t!("Enable")
                };
                Some(if denial.is_some() || self.busy.is_some() {
                    disabled_button(cx, "room-encrypt", label, Tone::Secondary).into_any_element()
                } else {
                    button(
                        cx,
                        "room-encrypt",
                        label,
                        Tone::Secondary,
                        cx.listener(|this, _, _, cx| {
                            this.general.confirm_encryption = true;
                            cx.notify();
                        }),
                    )
                    .into_any_element()
                })
            }
            None => None,
        };
        // Why it cannot be turned on only matters while it is off.
        let denial = denial.filter(|_| settings.encrypted == Some(false));
        kit::row(
            cx,
            diddy_i18n::t!("Room Encryption"),
            describe(Some(encryption_description(settings.encrypted)), denial),
            control,
        )
    }

    /// Asks again before turning encryption on, which cannot be undone.
    pub(super) fn encryption_dialog(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let off = self
            .settings
            .as_ref()
            .is_some_and(|settings| settings.encrypted == Some(false));
        if !self.general.confirm_encryption || !off {
            return None;
        }
        let theme = cx.theme().clone();
        let cancel = button(
            cx,
            "room-encrypt-cancel",
            diddy_i18n::t!("Cancel"),
            Tone::Quiet,
            cx.listener(|this, _, _, cx| {
                this.general.confirm_encryption = false;
                cx.notify();
            }),
        );
        let confirm = button(
            cx,
            "room-encrypt-confirm",
            diddy_i18n::t!("Enable E2E Encryption"),
            Tone::Primary,
            cx.listener(|this, _, _, cx| {
                this.general.confirm_encryption = false;
                this.change(RoomChange::EnableEncryption, cx);
                cx.notify();
            }),
        );
        Some(
            Modal::new("room-encrypt-dialog", diddy_i18n::t!("Enable Encryption"))
                .width(px(400.))
                .on_escape(cx.listener(|this, _, _, cx| {
                    this.general.confirm_encryption = false;
                    cx.notify();
                }))
                .child(
                    v_flex()
                        .gap(px(8.))
                        .child(diddy_i18n::t!(
                            "Are you sure? Once enabled, encryption cannot be disabled!"
                        ))
                        .child(div().text_color(theme.muted_foreground).child(
                            diddy_i18n::t!(
                                "New members may not be able to read older messages, and some bots and bridges stop working."
                            ),
                        )),
                )
                .footer(cancel)
                .footer(confirm)
                .into_any_element(),
        )
    }

    fn calls_row(&self, settings: &RoomSettings, cx: &mut Context<Self>) -> AnyElement {
        let denial = settings.access.denial(RoomSetting::Calls);
        let on = settings.everybody_may_call;
        let control = if denial.is_some() || self.busy.is_some() {
            div()
                .opacity(0.45)
                .child(kit::switch(cx, "room-calls", on, |_, _, _| {}))
                .into_any_element()
        } else {
            let view = cx.weak_entity();
            kit::switch(cx, "room-calls", on, move |allow, _, cx| {
                view.update(cx, |this, cx| {
                    this.change(RoomChange::EverybodyMayCall(allow), cx)
                })
                .ok();
            })
        };
        kit::row(
            cx,
            diddy_i18n::t!("Allow everybody to call"),
            describe(Some(calls_description(on)), denial),
            Some(control),
        )
    }

    fn id_row(&self, settings: &RoomSettings, cx: &mut Context<Self>) -> AnyElement {
        let room_id = settings.room_id.clone();
        let copy = button(
            cx,
            "room-id-copy",
            if self.general.copied {
                diddy_i18n::t!("Copied")
            } else {
                diddy_i18n::t!("Copy")
            },
            Tone::Secondary,
            cx.listener(move |this, _, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(room_id.clone()));
                this.general.copied = true;
                cx.notify();
            }),
        );
        kit::row(
            cx,
            diddy_i18n::t!("Room ID"),
            Some(settings.room_id.clone().into()),
            Some(copy.into_any_element()),
        )
    }
}

/// A section of the page while it is put together.
enum Section {
    /// Rows that share one card under a heading.
    Card(&'static str, Vec<AnyElement>),
    /// A section that brings its own heading and card.
    Whole(AnyElement),
}

/// Adds rows to the card under that heading, or starts one.
fn push_rows(sections: &mut Vec<Section>, title: &'static str, rows: Vec<AnyElement>) {
    let existing = sections.iter_mut().find_map(|section| match section {
        Section::Card(other, existing) if *other == title => Some(existing),
        _ => None,
    });
    match existing {
        Some(existing) => existing.extend(rows),
        None => sections.push(Section::Card(title, rows)),
    }
}

/// The other person of a direct chat, in place of the room's profile: their
/// picture, name and user ID, nothing to change.
fn partner_row(partner: &Partner, cx: &App) -> AnyElement {
    let avatar = crate::components::Avatar::new(partner.name.clone())
        .seed(partner.user_id.clone())
        .image(partner.avatar_url.clone())
        .tinted()
        .radius(px(12.))
        .size(px(56.));
    kit::row_between(
        cx,
        Some(avatar.into_any_element()),
        partner.name.clone(),
        Some(partner.user_id.clone().into()),
        None,
    )
}

/// The text under a row's title: what the setting does, then anything else
/// worth knowing, such as why it cannot be changed.
fn describe<'a>(
    base: Option<&'a str>,
    notes: impl IntoIterator<Item = &'a str>,
) -> Option<SharedString> {
    let text = base.into_iter().chain(notes).collect::<Vec<_>>().join(" ");
    (!text.is_empty()).then(|| text.into())
}

/// What a text field shows for the server's value. The fields are one line,
/// so a longer topic is joined up.
fn field_value(settings: &RoomSettings, setting: RoomSetting) -> String {
    match setting {
        RoomSetting::Name => settings.name.clone(),
        RoomSetting::Topic => settings.topic.lines().collect::<Vec<_>>().join(" "),
        _ => String::new(),
    }
}

/// Whether a field still shows what the server last said (or nothing was
/// loaded yet), so a newer value may replace it.
fn is_untouched(typed: &str, previous: Option<&str>) -> bool {
    previous.is_none_or(|previous| typed.trim() == previous.trim())
}

/// The join rules to choose from. "Knock & Invite" needs a room version that
/// knows it, unless it is already set. A rule set elsewhere that cannot be
/// chosen here is listed while it is the current one, so the select shows it.
fn join_options(knock_supported: bool, current: JoinRuleSetting) -> Vec<JoinRuleSetting> {
    let mut options = vec![JoinRuleSetting::Invite];
    if knock_supported || current == JoinRuleSetting::Knock {
        options.push(JoinRuleSetting::Knock);
    }
    options.push(JoinRuleSetting::Public);
    if !options.contains(&current) {
        options.push(current);
    }
    options
}

/// Title and description of the join rule row.
fn join_wording(is_space: bool) -> (&'static str, &'static str) {
    if is_space {
        (
            diddy_i18n::t!("Space Access"),
            diddy_i18n::t!("Change how people can join the space."),
        )
    } else {
        (
            diddy_i18n::t!("Room Access"),
            diddy_i18n::t!("Change how people can join the room."),
        )
    }
}

fn join_label(rule: JoinRuleSetting) -> &'static str {
    match rule {
        JoinRuleSetting::Invite => diddy_i18n::t!("Invite Only"),
        JoinRuleSetting::Knock => diddy_i18n::t!("Knock & Invite"),
        JoinRuleSetting::Public => diddy_i18n::t!("Public"),
        JoinRuleSetting::Restricted => diddy_i18n::t!("Space Members"),
        JoinRuleSetting::Other => diddy_i18n::t!("Unsupported"),
    }
}

fn join_note(rule: JoinRuleSetting) -> Option<&'static str> {
    match rule {
        JoinRuleSetting::Restricted => Some(diddy_i18n::t!(
            "Currently members of certain spaces can join. Choosing another option replaces that."
        )),
        JoinRuleSetting::Other => Some(diddy_i18n::t!(
            "The current rule is one Diddy does not know."
        )),
        _ => None,
    }
}

fn directory_description(is_space: bool) -> &'static str {
    if is_space {
        diddy_i18n::t!("List the space in the public directory to make it discoverable by others.")
    } else {
        diddy_i18n::t!("List the room in the public directory to make it discoverable by others.")
    }
}

/// Why the room cannot be published as it is. A listed one can always be
/// taken out again.
fn directory_note(listable: bool, listed: bool) -> Option<&'static str> {
    (!listable && !listed).then_some(diddy_i18n::t!(
        "Set access to Public or Knock & Invite to publish it."
    ))
}

fn history_options(current: HistorySetting) -> Vec<HistorySetting> {
    let mut options = vec![
        HistorySetting::Shared,
        HistorySetting::Invited,
        HistorySetting::Joined,
        HistorySetting::WorldReadable,
    ];
    if !options.contains(&current) {
        options.push(current);
    }
    options
}

fn history_label(history: HistorySetting) -> &'static str {
    match history {
        HistorySetting::Shared => diddy_i18n::t!("All Messages"),
        HistorySetting::Invited => diddy_i18n::t!("After Invite"),
        HistorySetting::Joined => diddy_i18n::t!("After Join"),
        HistorySetting::WorldReadable => diddy_i18n::t!("All Messages (Guests)"),
        HistorySetting::Other => diddy_i18n::t!("Unsupported"),
    }
}

fn retention_label(retention: Retention) -> String {
    match retention {
        Retention::Unlimited => diddy_i18n::t!("Off").to_owned(),
        Retention::Lifetime(ms) => retention::lifetime_label(ms),
        Retention::Unusable => diddy_i18n::t!("Unsupported").to_owned(),
    }
}

/// Where Diddy does not do what the room's value says.
fn retention_note(current: Retention) -> Option<&'static str> {
    match current {
        Retention::Lifetime(ms) if ms < retention::MIN_HIDE_AFTER_MS => Some(diddy_i18n::t!(
            "Diddy hides messages after one hour at the earliest."
        )),
        Retention::Unusable => Some(diddy_i18n::t!(
            "The room has a value Diddy cannot follow, so it hides nothing."
        )),
        Retention::Unlimited | Retention::Lifetime(_) => None,
    }
}

fn encryption_description(encrypted: Option<bool>) -> &'static str {
    match encrypted {
        Some(true) => {
            diddy_i18n::t!("Messages in this room are protected by end-to-end encryption.")
        }
        Some(false) => diddy_i18n::t!("Once enabled, encryption cannot be disabled!"),
        None => diddy_i18n::t!("The server has not said whether encryption is on."),
    }
}

fn calls_description(everybody: bool) -> &'static str {
    if everybody {
        diddy_i18n::t!("Everybody in the room can start and join calls.")
    } else {
        diddy_i18n::t!("Only people with the power level for it can start calls.")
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

    #[test]
    fn a_rule_from_elsewhere_is_listed_only_while_it_is_set() {
        use JoinRuleSetting::{Invite, Other, Public, Restricted};
        assert_eq!(
            join_options(false, Restricted),
            [Invite, Public, Restricted]
        );
        assert_eq!(join_options(false, Other), [Invite, Public, Other]);
        assert_eq!(history_options(HistorySetting::Joined).len(), 4);
        assert_eq!(
            history_options(HistorySetting::Other).last(),
            Some(&HistorySetting::Other)
        );
    }

    #[test]
    fn choices_use_the_old_names() {
        let join: Vec<&str> = join_options(true, JoinRuleSetting::Invite)
            .into_iter()
            .map(join_label)
            .collect();
        assert_eq!(join, ["Invite Only", "Knock & Invite", "Public"]);
        let history: Vec<&str> = history_options(HistorySetting::Shared)
            .into_iter()
            .map(history_label)
            .collect();
        assert_eq!(
            history,
            [
                "All Messages",
                "After Invite",
                "After Join",
                "All Messages (Guests)"
            ]
        );
        assert_eq!(join_wording(false).0, "Room Access");
        assert_eq!(join_wording(true).0, "Space Access");
    }

    #[test]
    fn publishing_needs_a_rule_strangers_can_use() {
        assert!(directory_note(false, false).is_some());
        // Taking a listed room out always works.
        assert_eq!(directory_note(false, true), None);
        assert_eq!(directory_note(true, false), None);
        assert!(directory_description(true).contains("space"));
        assert!(directory_description(false).contains("room"));
    }

    #[test]
    fn the_reason_follows_the_description() {
        assert_eq!(describe(None, None), None);
        assert_eq!(describe(Some("Does it."), None), Some("Does it.".into()));
        assert_eq!(describe(None, Some("No.")), Some("No.".into()));
        assert_eq!(
            describe(Some("Does it."), ["Note.", "No."]),
            Some("Does it. Note. No.".into())
        );
    }
}
