//! Settings → Notifications: this device (desktop notifications, sound), and
//! the account's push rules, which live on the homeserver and apply to every
//! device.

use diddy_core::settings::NotificationContent;
use diddy_core::{CoreFuture, NotificationDefaults, NotifyMode, NotifyTarget};
use gpui::prelude::*;
use gpui::{AnyElement, App, Context, Entity, SharedString, Window, div, px};

use super::cells::{self, Cell, Cells, End};
use super::kit::{
    self, Tone, button, card, error_line, fs, row, row_between, row_with, section_with, segmented,
    switch_row,
};
use super::layout::{Screen, Setting};
use super::rows::{Look, Row, switch_cell};
use super::{Page, SettingsView};
use crate::components::{IconButton, IconButtonSize, InputEvent, TextInput, h_flex};
use crate::icons::Icon;
use crate::native::{Haptic, haptic};
use crate::phone_alerts::Access;
use crate::phone_alerts_model;
use crate::settings as prefs;
use crate::theme::ActiveTheme as _;

fn can_add_keyword(value: &str, busy: bool) -> bool {
    !busy && !value.trim().is_empty()
}

fn should_clear_keyword(submitted: &str, current: &str, saved: bool) -> bool {
    saved && current == submitted
}

/// The labels of [`NotifyMode::ALL`].
const MODES: [&str; 3] = [
    diddy_i18n::t_mark!("Sound"),
    diddy_i18n::t_mark!("Silent"),
    diddy_i18n::t_mark!("Off"),
];

fn mode_index(mode: NotifyMode) -> usize {
    NotifyMode::ALL
        .iter()
        .position(|candidate| *candidate == mode)
        .unwrap_or(usize::MAX)
}

/// What the email notification row shows.
enum Email {
    Loading,
    /// The command failed or is not there yet.
    Unavailable(SharedString),
    /// No address on the account.
    None,
    On(bool),
}

/// The group of the page a change was made in, where its error shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Area {
    System,
    Defaults,
    Mentions,
    Keywords,
}

impl Area {
    fn of(target: NotifyTarget) -> Self {
        match target {
            NotifyTarget::MentionUserId
            | NotifyTarget::ContainsDisplayName
            | NotifyTarget::ContainsUsername
            | NotifyTarget::MentionRoom
            | NotifyTarget::ContainsRoom => Self::Mentions,
            NotifyTarget::DirectChats
            | NotifyTarget::DirectChatsEncrypted
            | NotifyTarget::Rooms
            | NotifyTarget::RoomsEncrypted => Self::Defaults,
        }
    }
}

pub struct NotificationsState {
    keyword: Entity<TextInput>,
    busy: bool,
    error: Option<(Area, SharedString)>,
    email: Email,
}

impl NotificationsState {
    pub(super) fn is_busy(&self) -> bool {
        self.busy
    }

    pub fn new(window: &mut Window, cx: &mut Context<SettingsView>) -> Self {
        let keyword = cx.new(|cx| {
            let input = TextInput::new(window, cx)
                .bare(true)
                .text_size(kit::field_size(cx));
            // On a phone there is no title over the field.
            if crate::state::on_phone(cx) {
                input.placeholder(diddy_i18n::t!("Add Keyword"))
            } else {
                input
            }
        });
        cx.subscribe_in(
            &keyword,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter { .. } => this.add_keyword(window, cx),
                InputEvent::Change => cx.notify(),
                _ => {}
            },
        )
        .detach();
        Self {
            keyword,
            busy: false,
            error: None,
            email: Email::Loading,
        }
    }

    pub fn refresh(
        &mut self,
        state: &Entity<crate::state::AppState>,
        cx: &mut Context<SettingsView>,
    ) {
        self.email = Email::Loading;
        let request = state.read(cx).core().email_notifications();
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| {
                this.notifications.email = match result {
                    Ok(Some(on)) => Email::On(on),
                    Ok(None) => Email::None,
                    Err(err) => Email::Unavailable(format!("{err:#}").into()),
                };
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}

impl SettingsView {
    fn notification_change(
        &mut self,
        area: Area,
        request: impl FnOnce(&diddy_core::Core) -> CoreFuture<()>,
        cx: &mut Context<Self>,
    ) {
        self.change_and_update(area, request, |_| {}, cx);
    }

    /// Runs one change at a time and keeps its error on screen.
    fn change_and_update(
        &mut self,
        area: Area,
        request: impl FnOnce(&diddy_core::Core) -> CoreFuture<()>,
        done: impl FnOnce(&mut Self) + 'static,
        cx: &mut Context<Self>,
    ) {
        if self.notifications.busy {
            return;
        }
        self.notifications.busy = true;
        self.notifications.error = None;
        let request = request(self.state.read(cx).core());
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| {
                this.notifications.busy = false;
                match result {
                    Ok(()) => done(this),
                    Err(err) => this.notifications.error = Some((area, format!("{err:#}").into())),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn set_email_notifications(&mut self, on: bool, cx: &mut Context<Self>) {
        self.change_and_update(
            Area::System,
            |core| core.set_email_notifications(on),
            move |this| this.notifications.email = Email::On(on),
            cx,
        );
    }

    fn add_keyword(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let typed = self.notifications.keyword.read(cx).value().to_owned();
        if !can_add_keyword(&typed, self.notifications.busy) {
            return;
        }
        self.notifications.busy = true;
        self.notifications.error = None;
        let request = self
            .state
            .read(cx)
            .core()
            .add_notification_keyword(typed.clone());
        cx.spawn_in(window, async move |this, cx| {
            let result = request.await;
            this.update_in(cx, |this, window, cx| {
                this.notifications.busy = false;
                let keyword = &this.notifications.keyword;
                if should_clear_keyword(&typed, keyword.read(cx).value(), result.is_ok()) {
                    keyword.update(cx, |input, cx| input.set_value("", window, cx));
                }
                if let Err(err) = result {
                    this.notifications.error = Some((Area::Keywords, format!("{err:#}").into()));
                }
                cx.notify();
            })
        })
        .detach();
        cx.notify();
    }

    /// The error of the last change, under the group it belongs to.
    fn area_error(&self, area: Area, cx: &gpui::App) -> Option<AnyElement> {
        self.notification_error(area)
            .map(|error| error_line(cx, error))
    }

    fn notification_error(&self, area: Area) -> Option<SharedString> {
        self.notifications
            .error
            .as_ref()
            .filter(|(failed, _)| *failed == area)
            .map(|(_, error)| error.clone())
    }

    fn email_row(&self, cx: &mut Context<Self>) -> AnyElement {
        let title = diddy_i18n::t!("Email Notification");
        match &self.notifications.email {
            Email::On(on) => {
                let view = cx.weak_entity();
                switch_row(
                    cx,
                    "email-notifications",
                    title,
                    Some(diddy_i18n::t!("Also get notifications by email.")),
                    *on,
                    move |value, _, cx| {
                        view.update(cx, |this, cx| this.set_email_notifications(value, cx))
                            .ok();
                    },
                )
            }
            Email::Loading => row(cx, title, Some(diddy_i18n::t!("Checking…").into()), None),
            Email::None => {
                let open = button(
                    "email-open-account",
                    diddy_i18n::t!("Open Account"),
                    Tone::Secondary,
                    cx.listener(|this, _, window, cx| this.show_page(Page::Account, window, cx)),
                );
                row(
                    cx,
                    title,
                    Some(diddy_i18n::t!("No email address is connected to your account.").into()),
                    Some(open.into_any_element()),
                )
            }
            Email::Unavailable(error) => {
                let retry = button(
                    "email-retry",
                    diddy_i18n::t!("Retry"),
                    Tone::Secondary,
                    cx.listener(|this, _, _, cx| {
                        this.notifications.refresh(&this.state, cx);
                        cx.notify();
                    }),
                );
                let error = error.clone();
                row_with(
                    cx,
                    title,
                    None,
                    Some(retry.into_any_element()),
                    error_line(cx, error),
                )
            }
        }
    }

    /// A Sound / Silent / Off switcher whose choices go to `apply`.
    fn mode_switcher(
        &self,
        cx: &mut Context<Self>,
        id: &'static str,
        name: impl Into<SharedString>,
        selected: Option<usize>,
        apply: impl Fn(&mut Self, usize, &mut Context<Self>) + 'static,
    ) -> AnyElement {
        let view = cx.weak_entity();
        segmented(
            id,
            name,
            &MODES,
            selected.unwrap_or(usize::MAX),
            move |index, _, cx| {
                view.update(cx, |this, cx| apply(this, index, cx)).ok();
            },
        )
    }

    pub(super) fn notification_row(&self, setting: Setting, cx: &mut Context<Self>) -> Option<Row> {
        let s = prefs::current(cx);
        let phone = crate::state::on_phone(cx);
        let row = Row::new(setting.title());
        Some(match setting {
            Setting::ShowNotifications => {
                let (title, note) = if phone {
                    (
                        diddy_i18n::t!("Notifications"),
                        diddy_i18n::t!("Messages, their sounds and call ringing on this device."),
                    )
                } else {
                    (
                        setting.title(),
                        diddy_i18n::t!(
                            "Desktop notifications, their sounds and call ringing on this device."
                        ),
                    )
                };
                Row::new(title).note(note).switch(
                    "desktop-notifications",
                    s.show_notifications,
                    |v, _, cx| prefs::edit(cx, |s| s.show_notifications = v),
                )
            }
            // The page is about notifications already, and a long German word needs the room.
            Setting::NotificationSound if phone => Row::new(diddy_i18n::t!("Sound")).switch(
                "notification-sound",
                s.notification_sounds,
                |v, _, cx| prefs::edit(cx, |s| s.notification_sounds = v),
            ),
            Setting::NotificationSound => row
                .note(diddy_i18n::t!("Play a sound for new messages."))
                .switch("notification-sound", s.notification_sounds, |v, _, cx| {
                    prefs::edit(cx, |s| s.notification_sounds = v)
                }),
            // How much of a message the notifications show, on this device.
            Setting::NotificationContent => row
                .note(diddy_i18n::t!(
                    "{{description}} On this device only, for system and in-app notifications.",
                    description = s.notification_content.description()
                ))
                .choice(
                    "notification-content",
                    Look::Segments,
                    NotificationContent::ALL.map(|content| match content {
                        NotificationContent::Full => diddy_i18n::t!("Full preview"),
                        NotificationContent::SenderAndRoom => diddy_i18n::t!("Sender and room"),
                        NotificationContent::Minimal => diddy_i18n::t!("New message"),
                    }),
                    NotificationContent::ALL
                        .iter()
                        .position(|content| *content == s.notification_content),
                    |index, _, cx| {
                        let content = NotificationContent::ALL[index];
                        prefs::edit(cx, move |s| s.notification_content = content);
                    },
                ),
            Setting::Notify(target) => {
                let state = self.state.read(cx);
                let mode = state.notification_defaults.as_ref()?.modes.get(target);
                let user_id = state.own_user_id().unwrap_or_default();
                let fact = match target {
                    NotifyTarget::MentionUserId => Some(user_id.to_owned()),
                    NotifyTarget::ContainsDisplayName => state
                        .profile(user_id)
                        .map(|profile| format!("\"{}\"", profile.name())),
                    NotifyTarget::ContainsUsername => {
                        Some(format!("\"{}\"", diddy_core::inbox::localpart(user_id)))
                    }
                    _ => None,
                };
                let view = cx.weak_entity();
                row.fact(fact.map(Into::into)).choice(
                    notify_id(target),
                    Look::Segments,
                    MODES.map(diddy_i18n::text),
                    mode.map(mode_index),
                    move |index, _, cx| {
                        view.update(cx, |this, cx| {
                            let mode = NotifyMode::ALL[index];
                            this.notification_change(
                                Area::of(target),
                                move |core| core.set_notify_mode(target, mode),
                                cx,
                            );
                        })
                        .ok();
                    },
                )
            }
            _ => return None,
        })
    }

    /// What decides whether anything arrives at all, at the top of the page: whether the system of
    /// a phone lets notifications through, and whether Diddy goes on in the background.
    pub(super) fn notifications_top(&self, cx: &App) -> Vec<Cells> {
        // A browser has a group of its own, and no system to ask below.
        #[cfg(target_family = "wasm")]
        if let Some(cells) = self.browser_alert_cells(cx) {
            return vec![cells];
        }
        let (Some(native), Some(access)) =
            (crate::native::native(cx), crate::phone_alerts::access(cx))
        else {
            return Vec::new();
        };
        let settings = prefs::get(cx);
        let mut groups = Vec::new();
        if access == Access::Denied {
            groups.push(
                Cells::new()
                    .cell(
                        Cell::new(
                            "notifications-open-system",
                            diddy_i18n::t!("Allow in the Settings"),
                        )
                        .color(cx.theme().primary)
                        .on_press(move |_, _, _| (native.open_notification_settings)()),
                    )
                    .note(diddy_i18n::t!(
                        "Your phone does not let Diddy show notifications."
                    )),
            );
        }
        let mut stay = Cells::new();
        if settings.show_notifications {
            stay = stay.cell(switch_cell(
                "stay-connected",
                diddy_i18n::t!("Stay Connected in the Background"),
                settings.stay_connected,
                false,
                |on, _, cx| prefs::edit(cx, |s| s.stay_connected = on),
            ));
        }
        groups.push(stay.note(phone_alerts_model::footer(settings, access)));
        groups
    }

    pub(super) fn notifications_page(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let defaults: Option<NotificationDefaults> =
            self.state.read(cx).notification_defaults.clone();

        // System.
        let mut rows = self.desktop_rows(
            &[
                Setting::ShowNotifications,
                Setting::NotificationSound,
                Setting::NotificationContent,
            ],
            window,
            cx,
        );
        rows.push(self.email_row(cx));
        let mut system = vec![card(cx, rows)];
        system.extend(self.area_error(Area::System, cx));
        #[cfg(not(target_family = "wasm"))]
        let mut sections: Vec<_> = {
            let top = self.notifications_top(cx).into_iter();
            top.filter_map(|cells| cells.draw(window, cx)).collect()
        };
        #[cfg(target_family = "wasm")]
        let mut sections = self.browser_alert_section(cx);
        sections.push(kit::section(diddy_i18n::t!("System"), system));

        let Some(defaults) = defaults else {
            sections.push(kit::hint(
                cx,
                diddy_i18n::t!("Sign in to choose what notifies you."),
            ));
            return sections;
        };

        let mut default_rows = self.desktop_rows(
            &[
                Setting::Notify(NotifyTarget::DirectChats),
                Setting::Notify(NotifyTarget::DirectChatsEncrypted),
                Setting::Notify(NotifyTarget::Rooms),
                Setting::Notify(NotifyTarget::RoomsEncrypted),
            ],
            window,
            cx,
        );
        default_rows.push(row(
            cx,
            diddy_i18n::t!("Per-room overrides"),
            Some(diddy_i18n::text(OVERRIDES).into()),
            Some(count_badge(cx, defaults.room_overrides)),
        ));
        let mut all_messages = vec![card(cx, default_rows)];
        all_messages.extend(self.area_error(Area::Defaults, cx));
        let all_messages = section_with(
            diddy_i18n::t!("All Messages"),
            badge_legend(cx, false),
            all_messages,
        );

        let mention_rows = self.desktop_rows(
            &[
                Setting::Notify(NotifyTarget::MentionUserId),
                Setting::Notify(NotifyTarget::ContainsDisplayName),
                Setting::Notify(NotifyTarget::ContainsUsername),
                Setting::Notify(NotifyTarget::MentionRoom),
                Setting::Notify(NotifyTarget::ContainsRoom),
            ],
            window,
            cx,
        );
        let mut mentions = vec![card(cx, mention_rows)];
        mentions.extend(self.area_error(Area::Mentions, cx));
        let mentions = section_with(diddy_i18n::t!("Mentions"), badge_legend(cx, true), mentions);

        // Keywords.
        let add = button(
            "add-keyword",
            diddy_i18n::t!("Add"),
            Tone::Secondary,
            cx.listener(|this, _, window, cx| this.add_keyword(window, cx)),
        );
        let mut keyword_rows = vec![row_with(
            cx,
            diddy_i18n::t!("Add Keyword"),
            Some(
                diddy_i18n::t!("Choose how to be notified about messages with your keywords.")
                    .into(),
            ),
            None,
            h_flex()
                .gap(px(8.))
                .child(
                    div()
                        .flex_1()
                        .child(kit::field(cx, self.notifications.keyword.clone())),
                )
                .child(add)
                .into_any_element(),
        )];
        for (index, keyword) in defaults.keywords.iter().enumerate() {
            let removed = keyword.clone();
            let cross = IconButton::new(
                ("remove-keyword", index),
                Icon::Cross,
                diddy_i18n::t!("Remove"),
            )
            .size(IconButtonSize::Small)
            .danger()
            .on_click(cx.listener(move |this, _, _, cx| {
                let keyword = removed.clone();
                this.notification_change(
                    Area::Keywords,
                    |core| core.remove_notification_keyword(keyword),
                    cx,
                );
            }))
            .into_any_element();
            let changed = keyword.clone();
            let switcher = div()
                .id(("keyword-mode", index))
                .child(self.mode_switcher(
                    cx,
                    "keyword-mode",
                    keyword.clone(),
                    defaults.modes.keyword(keyword).map(mode_index),
                    move |this, index, cx| {
                        let keyword = changed.clone();
                        let mode = NotifyMode::ALL[index];
                        this.notification_change(
                            Area::Keywords,
                            move |core| core.set_keyword_notify_mode(keyword, mode),
                            cx,
                        );
                    },
                ))
                .into_any_element();
            keyword_rows.push(row_between(
                cx,
                Some(cross),
                format!("\"{keyword}\""),
                None,
                Some(switcher),
            ));
        }
        let mut keywords = vec![card(cx, keyword_rows)];
        keywords.extend(self.area_error(Area::Keywords, cx));
        let keywords = section_with(diddy_i18n::t!("Keywords"), badge_legend(cx, true), keywords);

        let open = button(
            "block-open-account",
            diddy_i18n::t!("Open Account"),
            Tone::Secondary,
            cx.listener(|this, _, window, cx| this.show_page(Page::Account, window, cx)),
        );
        let block = kit::section(
            diddy_i18n::t!("Block Messages"),
            vec![card(
                cx,
                vec![row(
                    cx,
                    diddy_i18n::t!("Blocked Users"),
                    Some(
                        diddy_i18n::t!("Block people under Account to stop their messages.").into(),
                    ),
                    Some(open.into_any_element()),
                )],
            )],
        );

        sections.extend([all_messages, mentions, keywords, block]);
        sections
    }

    /// The error of the last change about messages or mentions, on a phone.
    pub(super) fn notify_error_cells(&self) -> Cells {
        let error = self.notifications.error.as_ref();
        Cells::new().error(
            error
                .filter(|(area, _)| matches!(area, Area::Defaults | Area::Mentions))
                .map(|(_, error)| error.clone()),
        )
    }

    /// How many rooms go their own way, on a phone.
    pub(super) fn override_cells(&self, cx: &mut Context<Self>) -> Cells {
        let defaults = self.state.read(cx).notification_defaults.as_ref();
        let cells = self.notify_error_cells();
        let Some(defaults) = defaults else {
            return cells.note(diddy_i18n::t!("Sign in to choose what notifies you."));
        };
        cells
            .cell(
                Cell::new("room-overrides", diddy_i18n::t!("Per-room overrides"))
                    .value(Some(defaults.room_overrides.to_string().into())),
            )
            .note(diddy_i18n::text(OVERRIDES))
    }

    /// Notifications by mail, on a phone.
    pub(super) fn email_cells(&self, cx: &mut Context<Self>) -> Cells {
        let title = diddy_i18n::t!("Email Notification");
        let error = self.notification_error(Area::System);
        let cell = Cell::new("email-notifications", title);
        let cells = match &self.notifications.email {
            Email::On(on) => {
                let view = cx.weak_entity();
                Cells::new()
                    .cell(switch_cell(
                        "email-notifications",
                        title,
                        *on,
                        self.notifications.busy,
                        move |on, _, cx| {
                            view.update(cx, |this, cx| this.set_email_notifications(on, cx))
                                .ok();
                        },
                    ))
                    .note(diddy_i18n::t!("Also get notifications by email."))
            }
            Email::Loading => Cells::new().cell(cell.end(End::Busy)),
            Email::None => Cells::new()
                .cell(cell.value(Some(diddy_i18n::t!("Off").into())))
                .note(diddy_i18n::t!(
                    "No email address is connected to your account."
                )),
            Email::Unavailable(error) => Cells::new()
                .cell(
                    Cell::new("email-retry", title)
                        .value(Some(diddy_i18n::t!("Retry").into()))
                        .on_press(cx.listener(|this, _, _, cx| {
                            this.notifications.refresh(&this.state, cx);
                            cx.notify();
                        })),
                )
                .error(Some(error.clone())),
        };
        cells.error(error)
    }

    pub(super) fn keyword_count(&self, cx: &App) -> Option<usize> {
        let defaults = self.state.read(cx).notification_defaults.as_ref()?;
        Some(defaults.keywords.len())
    }

    /// The keywords, each with its mode, and the field for another, on a phone.
    pub(super) fn keywords_cells(&self, cx: &mut Context<Self>) -> Vec<Cells> {
        let theme = cx.theme().clone();
        let enabled = can_add_keyword(
            self.notifications.keyword.read(cx).value(),
            self.notifications.busy,
        );
        let add = cells::word(
            "add-keyword",
            diddy_i18n::t!("Add"),
            enabled,
            &theme,
            cx.listener(|this, _, window, cx| this.add_keyword(window, cx)),
        );
        let field = Cells::new()
            .cell(cells::field(
                "keyword",
                None,
                self.notifications.keyword.clone(),
                End::Own(add),
                &theme,
            ))
            .note(diddy_i18n::t!(
                "Choose how to be notified about messages with your keywords."
            ))
            .error(self.notification_error(Area::Keywords));
        let defaults = self.state.read(cx).notification_defaults.clone();
        let known = defaults.into_iter().flat_map(|defaults| {
            defaults
                .keywords
                .iter()
                .map(|keyword| (keyword.clone(), defaults.modes.keyword(keyword)))
                .collect::<Vec<_>>()
        });
        let known = known.enumerate().map(|(index, (keyword, mode))| {
            let open = keyword.clone();
            Cell::new(("keyword", index), keyword)
                .value(mode.map(|mode| diddy_i18n::text(MODES[mode_index(mode)]).into()))
                .end(End::Chevron)
                .on_press(cx.listener(move |this, _, window, cx| {
                    this.push(Screen::Keyword(open.clone()), window, cx)
                }))
        });
        let known: Vec<_> = known.collect();
        vec![field, Cells::new().cells(known)]
    }

    /// What a message with `keyword` does, on a phone.
    pub(super) fn keyword_cells(&self, keyword: &str, cx: &mut Context<Self>) -> Vec<Cells> {
        let defaults = self.state.read(cx).notification_defaults.as_ref();
        let mode = defaults.and_then(|defaults| defaults.modes.keyword(keyword));
        let modes = NotifyMode::ALL
            .into_iter()
            .enumerate()
            .map(|(index, option)| {
                let keyword = keyword.to_owned();
                Cell::new(("keyword-mode", index), diddy_i18n::text(MODES[index]))
                    .end(End::Check(mode == Some(option)))
                    .on_press(cx.listener(move |this, _, _, cx| {
                        let keyword = keyword.clone();
                        haptic(Haptic::Selection, cx);
                        this.notification_change(
                            Area::Keywords,
                            move |core| core.set_keyword_notify_mode(keyword, option),
                            cx,
                        );
                    }))
            });
        let modes: Vec<_> = modes.collect();
        let removed = keyword.to_owned();
        let remove = Cell::new("keyword-remove", diddy_i18n::t!("Remove"))
            .color(cx.theme().danger)
            .on_press(cx.listener(move |this, _, window, cx| {
                let keyword = removed.clone();
                this.notification_change(
                    Area::Keywords,
                    |core| core.remove_notification_keyword(keyword),
                    cx,
                );
                this.go_back(window, cx);
            }));
        vec![
            Cells::titled(format!("\u{201c}{keyword}\u{201d}")).cells(modes),
            Cells::new().cell(remove),
        ]
    }
}

const OVERRIDES: &str =
    diddy_i18n::t_mark!("Room notification modes can be changed in each room's General settings.");

fn notify_id(target: NotifyTarget) -> &'static str {
    match target {
        NotifyTarget::DirectChats => "default-direct",
        NotifyTarget::DirectChatsEncrypted => "default-direct-encrypted",
        NotifyTarget::Rooms => "default-group",
        NotifyTarget::RoomsEncrypted => "default-group-encrypted",
        NotifyTarget::MentionUserId => "mention-user-id",
        NotifyTarget::ContainsDisplayName => "mention-display-name",
        NotifyTarget::ContainsUsername => "mention-username",
        NotifyTarget::MentionRoom => "mention-room",
        NotifyTarget::ContainsRoom => "contains-room",
    }
}

/// The grey count after "Per-room overrides" (a soft `Badge`).
fn count_badge(cx: &gpui::App, count: usize) -> AnyElement {
    let theme = cx.theme();
    div()
        .min_w(fs(20.))
        .h(fs(20.))
        .px(px(6.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(6.))
        .text_size(fs(12.))
        .font_weight(gpui::FontWeight::MEDIUM)
        .bg(theme.secondary)
        .text_color(theme.foreground)
        .child(count.to_string())
        .into_any_element()
}

/// "Badge" and a small count, the legend of what a notification counts as.
fn badge_legend(cx: &gpui::App, highlight: bool) -> AnyElement {
    let theme = cx.theme();
    h_flex()
        .gap(px(4.))
        .text_size(fs(12.))
        .text_color(theme.muted_foreground)
        .child(diddy_i18n::t!("Badge"))
        .child(
            div()
                .min_w(fs(16.))
                .h(fs(16.))
                .px(px(4.))
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .text_size(fs(11.))
                .font_weight(gpui::FontWeight::MEDIUM)
                .bg(if highlight {
                    theme.primary
                } else {
                    theme.secondary
                })
                .text_color(if highlight {
                    theme.primary_foreground
                } else {
                    theme.foreground
                })
                .child("1"),
        )
        .into_any_element()
}

#[cfg(test)]
mod spec;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adding_by_button_or_enter_requires_text_and_an_idle_request() {
        assert!(!can_add_keyword("  ", false));
        assert!(!can_add_keyword(" Projekt ", true));
        assert!(can_add_keyword(" Projekt ", false));
    }

    #[test]
    fn only_a_successful_save_clears_the_unchanged_keyword() {
        assert!(should_clear_keyword(" News ", " News ", true));
        assert!(!should_clear_keyword(" News ", "News", true));
        assert!(!should_clear_keyword("News", "News", false));
        assert!(!should_clear_keyword("News", "Sports", false));
    }

    #[test]
    fn delayed_success_preserves_the_next_keyword() {
        let submitted = "News";
        assert!(!should_clear_keyword(submitted, "Sports", true));
    }
}
