//! Settings → Notifications: this device (desktop notifications, sound), and
//! the account's push rules, which live on the homeserver and apply to every
//! device.

use diddy_core::settings::NotificationContent;
use diddy_core::{CoreFuture, NotificationDefaults, NotifyMode, NotifyModes, NotifyTarget};
use gpui::prelude::*;
use gpui::{AnyElement, App, Context, Entity, SharedString, Window, div, px};

use super::SettingsView;
use super::kit::{
    self, Tone, button, card, error_line, fs, row, row_between, row_with, section_with, segmented,
    switch_row,
};
use crate::components::{InputEvent, TextInput, h_flex};
use crate::icons::Icon;
use crate::settings as prefs;
use crate::theme::ActiveTheme as _;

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

/// How much of a message the notifications show, on this device.
fn content_row(cx: &App, current: NotificationContent) -> AnyElement {
    let labels = NotificationContent::ALL.map(|content| match content {
        NotificationContent::Full => diddy_i18n::t!("Full preview"),
        NotificationContent::SenderAndRoom => diddy_i18n::t!("Sender and room"),
        NotificationContent::Minimal => diddy_i18n::t!("New message"),
    });
    let selected = NotificationContent::ALL
        .iter()
        .position(|content| *content == current)
        .unwrap_or(0);
    row(
        cx,
        diddy_i18n::t!("Notification Content"),
        Some(
            diddy_i18n::t!(
                "{{description}} On this device only, for system and in-app notifications.",
                description = current.description()
            )
            .into(),
        ),
        Some(segmented(
            cx,
            "notification-content",
            &labels,
            selected,
            |index, _, cx| {
                let content = NotificationContent::ALL[index];
                prefs::edit(cx, move |s| s.notification_content = content);
            },
        )),
    )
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

pub struct NotificationsState {
    keyword: Entity<TextInput>,
    busy: bool,
    error: Option<SharedString>,
    email: Email,
}

impl NotificationsState {
    pub fn new(window: &mut Window, cx: &mut Context<SettingsView>) -> Self {
        let keyword = cx.new(|cx| TextInput::new(window, cx).bare(true).text_size(13.));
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
    /// Runs one change at a time and keeps its error on screen.
    fn notification_change(
        &mut self,
        request: impl FnOnce(&diddy_core::Core) -> CoreFuture<()>,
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
                this.notifications.error = result.err().map(|err| format!("{err:#}").into());
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Like [`Self::notification_change`], and the switch follows once the
    /// server has the change.
    fn set_email_notifications(&mut self, on: bool, cx: &mut Context<Self>) {
        if self.notifications.busy {
            return;
        }
        self.notifications.busy = true;
        self.notifications.error = None;
        let request = self.state.read(cx).core().set_email_notifications(on);
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| {
                this.notifications.busy = false;
                match result {
                    Ok(()) => this.notifications.email = Email::On(on),
                    Err(err) => this.notifications.error = Some(format!("{err:#}").into()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn add_keyword(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let typed = self.notifications.keyword.read(cx).value().to_owned();
        if self.notifications.busy || typed.trim().is_empty() {
            return;
        }
        self.notifications.busy = true;
        self.notifications.error = None;
        let request = self.state.read(cx).core().add_notification_keyword(typed);
        cx.spawn_in(window, async move |this, cx| {
            let result = request.await;
            this.update_in(cx, |this, window, cx| {
                this.notifications.busy = false;
                match result {
                    // Kept on failure, so it can be corrected.
                    Ok(()) => this
                        .notifications
                        .keyword
                        .update(cx, |input, cx| input.set_value("", window, cx)),
                    Err(err) => this.notifications.error = Some(format!("{err:#}").into()),
                }
                cx.notify();
            })
        })
        .detach();
        cx.notify();
    }

    /// A Sound / Silent / Off switcher whose choices go to `apply`.
    fn mode_switcher(
        &self,
        cx: &mut Context<Self>,
        id: &'static str,
        selected: Option<usize>,
        apply: impl Fn(&mut Self, usize, &mut Context<Self>) + 'static,
    ) -> AnyElement {
        let view = cx.weak_entity();
        segmented(
            cx,
            id,
            &MODES,
            selected.unwrap_or(usize::MAX),
            move |index, _, cx| {
                view.update(cx, |this, cx| apply(this, index, cx)).ok();
            },
        )
    }

    /// A Sound / Silent / Off row for one push rule, showing its mode.
    fn mode_row(
        &self,
        cx: &mut Context<Self>,
        id: &'static str,
        title: &'static str,
        description: Option<SharedString>,
        target: NotifyTarget,
        modes: &NotifyModes,
    ) -> AnyElement {
        let switcher = self.mode_switcher(
            cx,
            id,
            modes.get(target).map(mode_index),
            move |this, index, cx| {
                let mode = NotifyMode::ALL[index];
                this.notification_change(move |core| core.set_notify_mode(target, mode), cx);
            },
        );
        row(cx, title, description, Some(switcher))
    }

    pub(super) fn notifications_page(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let s = prefs::current(cx);
        let theme = cx.theme().clone();
        let defaults: Option<NotificationDefaults> =
            self.state.read(cx).notification_defaults.clone();

        // System.
        let email_row = match &self.notifications.email {
            Email::On(on) => {
                let view = cx.weak_entity();
                switch_row(
                    cx,
                    "email-notifications",
                    diddy_i18n::t!("Email Notification"),
                    Some(diddy_i18n::t!("Send notification to your email.")),
                    *on,
                    move |value, _, cx| {
                        view.update(cx, |this, cx| this.set_email_notifications(value, cx))
                            .ok();
                    },
                )
            }
            other => {
                let text: SharedString = match other {
                    Email::Loading => diddy_i18n::t!("Checking…").into(),
                    Email::None => {
                        diddy_i18n::t!("Your account does not have any email attached.").into()
                    }
                    Email::Unavailable(error) => error.clone(),
                    Email::On(_) => unreachable!(),
                };
                h_flex()
                    .w_full()
                    .px(px(16.))
                    .py(px(14.))
                    .child(
                        div()
                            .flex_1()
                            .child(
                                div()
                                    .text_size(fs(13.))
                                    .line_height(fs(18.))
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .child(diddy_i18n::t!("Email Notification")),
                            )
                            .child(
                                div()
                                    .text_size(fs(12.))
                                    .line_height(fs(16.))
                                    .text_color(if matches!(other, Email::Loading) {
                                        theme.muted_foreground
                                    } else {
                                        theme.danger
                                    })
                                    .child(text),
                            ),
                    )
                    .into_any_element()
            }
        };
        let system = kit::section(
            diddy_i18n::t!("System"),
            vec![card(
                cx,
                vec![
                    switch_row(
                        cx,
                        "desktop-notifications",
                        diddy_i18n::t!("Desktop Notifications"),
                        Some(diddy_i18n::t!(
                            "Desktop notifications, their sounds and call ringing on this device."
                        )),
                        s.show_notifications,
                        |v, _, cx| prefs::edit(cx, |s| s.show_notifications = v),
                    ),
                    content_row(cx, s.notification_content),
                    switch_row(
                        cx,
                        "notification-sound",
                        diddy_i18n::t!("Notification Sound"),
                        Some(diddy_i18n::t!("Play a sound when new messages arrive.")),
                        s.notification_sounds,
                        |v, _, cx| prefs::edit(cx, |s| s.notification_sounds = v),
                    ),
                    email_row,
                ],
            )],
        );

        let Some(defaults) = defaults else {
            return vec![
                system,
                kit::hint(cx, diddy_i18n::t!("Sign in to choose what notifies you.")),
            ];
        };

        let modes = &defaults.modes;
        let overrides = row(
            cx,
            diddy_i18n::t!("Per-room overrides"),
            Some(
                diddy_i18n::t!(
                    "Room notification modes can be changed in each room's General settings."
                )
                .into(),
            ),
            Some(count_badge(cx, defaults.room_overrides)),
        );
        let default_rows = vec![
            self.mode_row(
                cx,
                "default-direct",
                diddy_i18n::t!("1-to-1 Chats"),
                None,
                NotifyTarget::DirectChats,
                modes,
            ),
            self.mode_row(
                cx,
                "default-direct-encrypted",
                diddy_i18n::t!("1-to-1 Chats (Encrypted)"),
                None,
                NotifyTarget::DirectChatsEncrypted,
                modes,
            ),
            self.mode_row(
                cx,
                "default-group",
                diddy_i18n::t!("Rooms"),
                None,
                NotifyTarget::Rooms,
                modes,
            ),
            self.mode_row(
                cx,
                "default-group-encrypted",
                diddy_i18n::t!("Rooms (Encrypted)"),
                None,
                NotifyTarget::RoomsEncrypted,
                modes,
            ),
            overrides,
        ];
        let all_messages = section_with(
            diddy_i18n::t!("All Messages"),
            badge_legend(cx, false),
            vec![card(cx, default_rows)],
        );

        let user_id = match &self.state.read(cx).session {
            diddy_core::SessionState::LoggedIn { user_id, .. } => user_id.clone(),
            _ => String::new(),
        };
        let display_name = self
            .state
            .read(cx)
            .profile(&user_id)
            .map(|profile| profile.name().to_owned());
        let local_part = user_id
            .trim_start_matches('@')
            .split(':')
            .next()
            .unwrap_or_default()
            .to_owned();
        let mention_rows = vec![
            self.mode_row(
                cx,
                "mention-user-id",
                diddy_i18n::t!("Mention User ID"),
                Some(user_id.clone().into()),
                NotifyTarget::MentionUserId,
                modes,
            ),
            self.mode_row(
                cx,
                "mention-display-name",
                diddy_i18n::t!("Contains Display Name"),
                display_name.map(|name| format!("\"{name}\"").into()),
                NotifyTarget::ContainsDisplayName,
                modes,
            ),
            self.mode_row(
                cx,
                "mention-username",
                diddy_i18n::t!("Contains Username"),
                Some(format!("\"{local_part}\"").into()),
                NotifyTarget::ContainsUsername,
                modes,
            ),
            self.mode_row(
                cx,
                "mention-room",
                diddy_i18n::t!("Mention @room"),
                None,
                NotifyTarget::MentionRoom,
                modes,
            ),
            self.mode_row(
                cx,
                "contains-room",
                diddy_i18n::t!("Contains @room"),
                None,
                NotifyTarget::ContainsRoom,
                modes,
            ),
        ];
        let mentions = section_with(
            diddy_i18n::t!("Mentions"),
            badge_legend(cx, true),
            vec![card(cx, mention_rows)],
        );

        // Keywords.
        let add = button(
            cx,
            "add-keyword",
            diddy_i18n::t!("Save"),
            Tone::Secondary,
            cx.listener(|this, _, window, cx| this.add_keyword(window, cx)),
        );
        let mut keyword_rows = vec![row_with(
            cx,
            diddy_i18n::t!("Add Keyword"),
            Some(
                diddy_i18n::t!(
                    "Set a notification preference for messages containing the given keyword."
                )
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
            let cross = kit::icon_square(cx, ("remove-keyword", index), Icon::Cross)
                .size(px(24.))
                .rounded_full()
                .on_click(cx.listener(move |this, _, _, cx| {
                    let keyword = removed.clone();
                    this.notification_change(|core| core.remove_notification_keyword(keyword), cx);
                }))
                .into_any_element();
            let changed = keyword.clone();
            let switcher = div()
                .id(("keyword-mode", index))
                .child(self.mode_switcher(
                    cx,
                    "keyword-mode",
                    defaults.modes.keyword(keyword).map(mode_index),
                    move |this, index, cx| {
                        let keyword = changed.clone();
                        let mode = NotifyMode::ALL[index];
                        this.notification_change(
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
        let keywords = section_with(
            diddy_i18n::t!("Keywords"),
            badge_legend(cx, true),
            vec![card(cx, keyword_rows)],
        );

        let block = kit::section(
            diddy_i18n::t!("Block Messages"),
            vec![card(
                cx,
                vec![
                    div()
                        .w_full()
                        .px(px(16.))
                        .py(px(18.))
                        .text_size(fs(12.))
                        .text_color(theme.muted_foreground)
                        .child(diddy_i18n::t!(
                            "This option has been moved to \"Account > Blocked Users\" section."
                        ))
                        .into_any_element(),
                ],
            )],
        );

        let mut sections = vec![system, all_messages, mentions, keywords, block];
        if let Some(error) = self.notifications.error.clone() {
            sections.push(error_line(cx, error));
        }
        sections
    }
}

/// "Badge" and a small count, the legend of what a notification counts as.
/// The grey count after "Per-room overrides" (a soft `Badge`).
fn count_badge(cx: &gpui::App, count: usize) -> AnyElement {
    let theme = cx.theme();
    div()
        .min_w(px(20.))
        .h(px(20.))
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

fn badge_legend(cx: &gpui::App, highlight: bool) -> AnyElement {
    let theme = cx.theme();
    h_flex()
        .gap(px(4.))
        .text_size(fs(12.))
        .text_color(theme.muted_foreground)
        .child(diddy_i18n::t!("Badge"))
        .child(
            div()
                .min_w(px(16.))
                .h(px(16.))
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
