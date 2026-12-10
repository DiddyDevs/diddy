//! Settings → Notifications: this device (desktop notifications, sound), and
//! the account's push rules, which live on the homeserver and apply to every
//! device.

use diddy_core::{
    CoreFuture, NotificationDefaults, NotificationLevel, NotifyMode, NotifyTarget, RoomKind,
};
use gpui::prelude::*;
use gpui::{AnyElement, Context, Entity, SharedString, Window, div, px};

use super::SettingsView;
use super::kit::{
    self, Tone, button, card, error_line, fs, row, row_with, section_with, segmented, switch_row,
};
use crate::components::{InputEvent, TextInput, h_flex};
use crate::settings as prefs;
use crate::theme::ActiveTheme as _;

const MODES: [&str; 3] = ["Sound", "Silent", "Off"];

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

    /// A default for direct chats or rooms: "Sound" is all messages, "Off"
    /// leaves mentions and keywords; silent notifications need #79.
    fn default_row(
        &self,
        cx: &mut Context<Self>,
        id: &'static str,
        title: &'static str,
        kind: RoomKind,
        target: NotifyTarget,
        current: Option<NotificationLevel>,
    ) -> AnyElement {
        let selected = match current {
            Some(NotificationLevel::AllMessages) => Some(0),
            Some(NotificationLevel::MentionsOnly) => Some(2),
            _ => None,
        };
        let switcher = self.mode_switcher(cx, id, selected, move |this, index, cx| match index {
            0 => this.notification_change(
                |core| core.set_default_notification_level(kind, NotificationLevel::AllMessages),
                cx,
            ),
            2 => this.notification_change(
                |core| core.set_default_notification_level(kind, NotificationLevel::MentionsOnly),
                cx,
            ),
            _ => this
                .notification_change(|core| core.set_notify_mode(target, NotifyMode::Silent), cx),
        });
        row(
            cx,
            title,
            Some("Encrypted and unencrypted.".into()),
            Some(switcher),
        )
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
                    "Email Notification",
                    Some("Send notification to your email."),
                    *on,
                    move |value, _, cx| {
                        view.update(cx, |this, cx| {
                            this.notification_change(|core| core.set_email_notifications(value), cx)
                        })
                        .ok();
                    },
                )
            }
            other => {
                let text: SharedString = match other {
                    Email::Loading => "Checking…".into(),
                    Email::None => "Your account does not have any email attached.".into(),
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
                                    .child("Email Notification"),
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
            "System",
            vec![card(
                cx,
                vec![
                    switch_row(
                        cx,
                        "desktop-notifications",
                        "Desktop Notifications",
                        Some(
                            "Desktop notifications, their sounds and call ringing on this device.",
                        ),
                        s.show_notifications,
                        |v, _, cx| prefs::edit(cx, |s| s.show_notifications = v),
                    ),
                    switch_row(
                        cx,
                        "notification-sound",
                        "Notification Sound",
                        Some("Play a sound when new messages arrive."),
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
                kit::hint(cx, "Sign in to choose what notifies you."),
            ];
        };

        // One default each: Diddy keeps encrypted and unencrypted rooms alike.
        let default_rows = vec![
            self.default_row(
                cx,
                "default-direct",
                "1-to-1 Chats",
                RoomKind::Direct,
                NotifyTarget::DirectChats,
                defaults.direct,
            ),
            self.default_row(
                cx,
                "default-group",
                "Rooms",
                RoomKind::Group,
                NotifyTarget::Rooms,
                defaults.group,
            ),
        ];
        let all_messages = section_with(
            "All Messages",
            badge_legend(cx, false),
            vec![card(cx, default_rows)],
        );

        // Mentions: only `@room` is readable and writable so far.
        let user_id = match &self.state.read(cx).session {
            diddy_core::SessionState::LoggedIn { user_id, .. } => user_id.clone(),
            _ => String::new(),
        };
        let local_part = user_id
            .trim_start_matches('@')
            .split(':')
            .next()
            .unwrap_or_default()
            .to_owned();
        let unread_mode =
            |this: &Self, cx: &mut Context<Self>, id: &'static str, target: NotifyTarget| {
                // These rules cannot be read yet, so none is marked.
                this.mode_switcher(cx, id, None, move |this, index, cx| {
                    let mode = [NotifyMode::Sound, NotifyMode::Silent, NotifyMode::Off][index];
                    this.notification_change(move |core| core.set_notify_mode(target, mode), cx);
                })
            };
        let mention_row = |this: &Self,
                           cx: &mut Context<Self>,
                           id: &'static str,
                           title: &'static str,
                           description: Option<String>,
                           target: NotifyTarget| {
            let switcher = unread_mode(this, cx, id, target);
            row(cx, title, description.map(Into::into), Some(switcher))
        };
        let room_mentions = defaults.room_mentions;
        let room_switcher = self.mode_switcher(
            cx,
            "mention-room",
            room_mentions.map(|on| if on { 0 } else { 2 }),
            |this, index, cx| match index {
                0 => this.notification_change(|core| core.set_room_mentions_enabled(true), cx),
                2 => this.notification_change(|core| core.set_room_mentions_enabled(false), cx),
                _ => this.notification_change(
                    |core| core.set_notify_mode(NotifyTarget::MentionRoom, NotifyMode::Silent),
                    cx,
                ),
            },
        );
        let mention_rows = vec![
            mention_row(
                self,
                cx,
                "mention-user-id",
                "Mention User ID",
                Some(user_id.clone()),
                NotifyTarget::MentionUserId,
            ),
            mention_row(
                self,
                cx,
                "mention-display-name",
                "Contains Display Name",
                Some(format!("\"{local_part}\"")),
                NotifyTarget::ContainsDisplayName,
            ),
            mention_row(
                self,
                cx,
                "mention-username",
                "Contains Username",
                Some(format!("\"{local_part}\"")),
                NotifyTarget::ContainsUsername,
            ),
            row(
                cx,
                "Mention @room",
                room_mentions
                    .is_none()
                    .then(|| "Your homeserver does not offer this setting.".into()),
                Some(room_switcher),
            ),
            mention_row(
                self,
                cx,
                "contains-room",
                "Contains @room",
                None,
                NotifyTarget::ContainsRoom,
            ),
        ];
        let mentions = section_with(
            "Mentions",
            badge_legend(cx, true),
            vec![
                card(cx, mention_rows),
                kit::hint(
                    cx,
                    format!(
                        "Only “Mention @room” can be changed so far (#{}).",
                        diddy_core::planned::issue::SILENT_NOTIFICATIONS
                    ),
                ),
            ],
        );

        // Keywords.
        let add = button(
            cx,
            "add-keyword",
            "Save",
            Tone::Secondary,
            cx.listener(|this, _, window, cx| this.add_keyword(window, cx)),
        );
        let mut keyword_rows = vec![row_with(
            cx,
            "Add Keyword",
            Some("Set a notification preference for messages containing the given keyword.".into()),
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
            keyword_rows.push(row(
                cx,
                keyword.clone(),
                None,
                Some(
                    kit::pill(
                        cx,
                        ("remove-keyword", index),
                        "Remove",
                        Tone::Secondary,
                        cx.listener(move |this, _, _, cx| {
                            let keyword = removed.clone();
                            this.notification_change(
                                |core| core.remove_notification_keyword(keyword),
                                cx,
                            );
                        }),
                    )
                    .into_any_element(),
                ),
            ));
        }
        let keywords = section_with(
            "Keywords",
            badge_legend(cx, true),
            vec![card(cx, keyword_rows)],
        );

        let block = kit::section(
            "Block Messages",
            vec![card(
                cx,
                vec![
                    div()
                        .w_full()
                        .px(px(16.))
                        .py(px(18.))
                        .text_size(fs(12.))
                        .text_color(theme.muted_foreground)
                        .child("This option has been moved to \"Account > Blocked Users\" section.")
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
fn badge_legend(cx: &gpui::App, highlight: bool) -> AnyElement {
    let theme = cx.theme();
    h_flex()
        .gap(px(4.))
        .text_size(fs(12.))
        .text_color(theme.muted_foreground)
        .child("Badge")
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
