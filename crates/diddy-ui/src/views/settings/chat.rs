//! Settings → Chat: messages, timeline, media, editor and date and time.

use diddy_core::DeviceVerification;
use diddy_core::settings::{MessageLayout, MessageSpacing, ReplySwipe, format_date};
use gpui::prelude::*;
use gpui::{AnyElement, Context, FontWeight, Window, div, px};

use super::SettingsView;
use super::cells::{self, Cells, End};
use super::kit::{self, Tone, card, fs, row_with, section};
use super::layout::Setting;
use super::rows::{Control, Look, Row};
use crate::components::{IconButton, IconButtonSize, InputEvent, TextInput, h_flex, v_flex};
use crate::icons::Icon;
use crate::settings as prefs;
use crate::theme::ActiveTheme as _;
use crate::timeline_model::{parts, today, weekday};

/// The presets of "Date Format"; the empty one is "Custom".
pub const DATE_PRESETS: [&str; 6] = [
    "D MMM YYYY",
    "DD/MM/YYYY",
    "MM/DD/YYYY",
    "YYYY/MM/DD",
    "YYYY-MM-DD",
    "",
];

/// Room switches limit the services selected locally.
pub(crate) const URL_PREVIEW_TEXT: &str = diddy_i18n::t_mark!(
    "Allow selected previews in unencrypted rooms. Choose services below on this device."
);

/// What "Link Previews in Encrypted Rooms" says is contacted. It is on unless
/// turned off here (or on another device that shares this setting).
pub(crate) const URL_PREVIEW_ENCRYPTED_TEXT: &str = diddy_i18n::t_mark!(
    "Allow selected previews in encrypted rooms. Requests go directly to the selected services."
);

/// Today formatted with `pattern`.
pub fn today_as(pattern: &str) -> String {
    let date = today();
    let (year, month, day) = parts(date);
    format_date(pattern, year, month, day, weekday(date))
}

pub struct ChatState {
    custom_date: gpui::Entity<TextInput>,
    /// The "Custom" preset is chosen, whatever the stored pattern looks like.
    custom: bool,
    /// The tokens of a custom date format are listed under the field.
    date_help: bool,
}

impl ChatState {
    pub fn new(window: &mut Window, cx: &mut Context<SettingsView>) -> Self {
        let custom_date = cx.new(|cx| {
            let input = TextInput::new(window, cx).placeholder("D MMM YYYY");
            cells::sized(input, cx)
        });
        // Typing only changes the field; Save or Enter stores the pattern.
        cx.subscribe(
            &custom_date,
            |this, _, event: &InputEvent, cx| match event {
                InputEvent::PressEnter { .. } => this.save_custom_date(cx),
                InputEvent::Change => cx.notify(),
                _ => {}
            },
        )
        .detach();
        let stored = prefs::get(cx).date_format.clone();
        let custom = !DATE_PRESETS.contains(&stored.as_str());
        custom_date.update(cx, |input, cx| input.set_value(stored, window, cx));
        Self {
            custom_date,
            custom,
            date_help: false,
        }
    }
}

/// Whether "Hide My Activity" shows as on: only when neither is
/// sent.
pub fn hides_activity(send_typing: bool, send_read_receipts: bool) -> bool {
    !send_typing && !send_read_receipts
}

/// The custom pattern Save would store: the typed one, trimmed, if it differs
/// from the stored one and is not empty.
pub fn custom_date_change(typed: &str, stored: &str) -> Option<String> {
    let typed = typed.trim();
    (!typed.is_empty() && typed != stored).then(|| typed.to_owned())
}

/// The help of the custom date format: tokens and what they print, by group.
pub const DATE_TOKENS: [(&str, &[(&str, &str)]); 5] = [
    (
        diddy_i18n::t_mark!("Day"),
        &[
            ("D", diddy_i18n::t_mark!("1 to 31")),
            ("DD", diddy_i18n::t_mark!("01 to 31")),
        ],
    ),
    (
        diddy_i18n::t_mark!("Month"),
        &[
            ("M", diddy_i18n::t_mark!("1 to 12")),
            ("MM", diddy_i18n::t_mark!("01 to 12")),
            ("MMM", diddy_i18n::t_mark!("short name")),
            ("MMMM", diddy_i18n::t_mark!("full name")),
        ],
    ),
    (
        diddy_i18n::t_mark!("Year"),
        &[
            ("YY", diddy_i18n::t_mark!("two digits")),
            ("YYYY", diddy_i18n::t_mark!("four digits")),
        ],
    ),
    (
        diddy_i18n::t_mark!("Weekday"),
        &[
            ("dd", diddy_i18n::t_mark!("two letters")),
            ("ddd", diddy_i18n::t_mark!("short name")),
            ("dddd", diddy_i18n::t_mark!("full name")),
            ("d", diddy_i18n::t_mark!("number, Sunday is 0")),
        ],
    ),
    (
        diddy_i18n::t_mark!("Text"),
        &[("[at]", diddy_i18n::t_mark!("printed as it is"))],
    ),
];

/// What "Only verified devices" for messages does. `pending`: the running
/// client still has the other value. `unverified`: this session is not.
pub fn message_trust_description(on: bool, pending: bool, unverified: bool) -> String {
    let mut text = if on {
        diddy_i18n::t!(
            "In encrypted rooms, only devices their owner has verified can read your messages, and you only see messages from such devices. People without verification cannot read you, nor you them. Calls use verified devices only too."
        )
    } else {
        diddy_i18n::t!(
            "Off: like Element, every device of the people in a room can read your messages, verified or not."
        )
    }
    .to_owned();
    if on && unverified {
        text.push(' ');
        text.push_str(diddy_i18n::t!(
            "This session is not verified: you cannot send messages until you verify it."
        ));
    }
    if pending {
        text.push(' ');
        text.push_str(diddy_i18n::t!(
            "Applies after you quit Diddy and open it again."
        ));
    }
    text
}

impl SettingsView {
    fn save_custom_date(&mut self, cx: &mut Context<Self>) {
        let typed = self.chat.custom_date.read(cx).value().to_owned();
        let stored = prefs::get(cx).date_format.clone();
        if let Some(pattern) = custom_date_change(&typed, &stored) {
            prefs::edit(cx, |s| s.date_format = pattern);
        }
        cx.notify();
    }

    fn reset_custom_date(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let stored = prefs::get(cx).date_format.clone();
        self.chat
            .custom_date
            .update(cx, |input, cx| input.set_value(stored, window, cx));
        cx.notify();
    }

    /// The field of a custom date format with its help (or, after a change,
    /// reset) button inside, Save after it and the help under it.
    fn custom_date_field(&mut self, stored: &str, cx: &mut Context<Self>) -> AnyElement {
        let typed = self.chat.custom_date.read(cx).value().to_owned();
        let changed = custom_date_change(&typed, stored).is_some();
        let help = self.chat.date_help;
        let inner_button = if typed.trim() != stored {
            IconButton::new("date-format-reset", Icon::Cross, diddy_i18n::t!("Undo"))
                .size(IconButtonSize::Small)
                .on_click(cx.listener(|this, _, window, cx| this.reset_custom_date(window, cx)))
        } else {
            IconButton::new("date-format-help", Icon::Info, diddy_i18n::t!("Formatting"))
                .size(IconButtonSize::Small)
                .active(help)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.chat.date_help = !this.chat.date_help;
                    cx.notify();
                }))
        };
        let input = h_flex()
            .w_full()
            .gap(px(8.))
            .child(div().flex_1().child(self.chat.custom_date.clone()))
            .child(inner_button);
        let save = if changed {
            kit::button(
                "date-format-save",
                diddy_i18n::t!("Save"),
                Tone::Primary,
                cx.listener(|this, _, _, cx| this.save_custom_date(cx)),
            )
        } else {
            kit::disabled_button("date-format-save", diddy_i18n::t!("Save"), Tone::Secondary)
        };
        v_flex()
            .w_full()
            .gap(px(8.))
            .child(
                h_flex()
                    .w_full()
                    .gap(px(8.))
                    .child(div().flex_1().child(kit::field_with(
                        cx,
                        self.chat.custom_date.clone(),
                        input,
                    )))
                    .child(save),
            )
            .when(help, |el| el.child(date_help(cx)))
            .into_any_element()
    }

    pub(super) fn chat_row(&self, setting: Setting, cx: &mut Context<Self>) -> Option<Row> {
        let s = prefs::current(cx);
        let row = Row::new(setting.title());
        Some(match setting {
            Setting::MessageLayout => row
                .note(diddy_i18n::t!(
                    "How names, pictures and messages are arranged. Messenger shows your own messages on the right."
                ))
                .choice(
                    "message-layout",
                    Look::Segments,
                    MessageLayout::ALL.map(MessageLayout::label),
                    MessageLayout::ALL
                        .iter()
                        .position(|l| *l == s.message_layout),
                    |index, _, cx| {
                        prefs::edit(cx, |s| s.message_layout = MessageLayout::ALL[index])
                    },
                ),
            Setting::MessageSpacing => row
                .note(diddy_i18n::t!("The room between messages."))
                .choice(
                    "message-spacing",
                    Look::Menu,
                    MessageSpacing::ALL.map(MessageSpacing::label),
                    MessageSpacing::ALL
                        .iter()
                        .position(|v| *v == s.message_spacing),
                    |index, _, cx| {
                        prefs::edit(cx, |s| s.message_spacing = MessageSpacing::ALL[index])
                    },
                ),
            Setting::ReplySwipe => row
                .note(diddy_i18n::t!(
                    "Which way a finger drags a message to reply to it. Automatic is to the right in Messenger and to the left in the other layouts."
                ))
                .choice(
                    "reply-swipe",
                    Look::Menu,
                    ReplySwipe::ALL.map(ReplySwipe::label),
                    ReplySwipe::ALL.iter().position(|v| *v == s.reply_swipe),
                    |index, _, cx| prefs::edit(cx, |s| s.reply_swipe = ReplySwipe::ALL[index]),
                ),
            Setting::LegacyColor => row
                .note(diddy_i18n::t!(
                    "Colors names by their user ID, as other Matrix apps do."
                ))
                .switch("legacy-color", s.legacy_username_color, |v, _, cx| {
                    prefs::edit(cx, |s| s.legacy_username_color = v)
                }),
            Setting::MessageTrust => {
                let state = self.state.read(cx);
                row.note(message_trust_description(
                    s.message_verified_devices_only,
                    state.message_trust_pending(s.message_verified_devices_only),
                    state.encryption.device == DeviceVerification::Unverified,
                ))
                .switch(
                    "message-verified-devices-only",
                    s.message_verified_devices_only,
                    |v, _, cx| prefs::edit(cx, |s| s.message_verified_devices_only = v),
                )
            }
            Setting::EnterNewline => row.note(newline_text(crate::state::on_phone(cx))).switch(
                "enter-newline",
                s.enter_for_newline,
                |v, _, cx| prefs::edit(cx, |s| s.enter_for_newline = v),
            ),
            Setting::Markdown => row
                .note(diddy_i18n::t!(
                    "Turns **bold**, lists and code you type into formatted text."
                ))
                .switch("markdown", s.markdown_formatting, |v, _, cx| {
                    prefs::edit(cx, |s| s.markdown_formatting = v)
                }),
            Setting::SpellCheck => row
                .note(diddy_i18n::t!("Underline misspelled words while you type."))
                .switch("spell-check", s.spell_check, |v, _, cx| {
                    prefs::edit(cx, |s| s.spell_check = v)
                }),
            Setting::HideActivity => row
                .note(diddy_i18n::t!(
                    "Send no typing notices and no read receipts, so others cannot see what you are doing."
                ))
                .switch(
                    "hide-activity",
                    hides_activity(s.send_typing_notifications, s.send_read_receipts),
                    |hide, _, cx| {
                        prefs::edit(cx, |s| {
                            s.send_typing_notifications = !hide;
                            s.send_read_receipts = !hide;
                        })
                    },
                ),
            Setting::NoAutoLoad => row
                .note(diddy_i18n::t!(
                    "Pictures and videos load only when you click them."
                ))
                .switch("no-autoload", !s.media_auto_load, |v, _, cx| {
                    prefs::edit(cx, |s| s.media_auto_load = !v)
                }),
            Setting::UrlPreview => row.note(diddy_i18n::text(URL_PREVIEW_TEXT)).switch(
                "url-preview",
                s.url_preview,
                |v, _, cx| prefs::edit(cx, |s| s.url_preview = v),
            ),
            Setting::UrlPreviewEncrypted => row
                .note(diddy_i18n::text(URL_PREVIEW_ENCRYPTED_TEXT))
                .switch("url-preview-enc", s.url_preview_encrypted, |v, _, cx| {
                    prefs::edit(cx, |s| s.url_preview_encrypted = v)
                }),
            Setting::EmbedWeb => row
                .note(diddy_i18n::t!(
                    "Your homeserver may receive links from unencrypted rooms. Sites and image hosts can see your IP address."
                ))
                .switch("embed-web", s.embeds.web, |v, _, cx| {
                    prefs::edit(cx, |s| s.embeds.web = v)
                }),
            Setting::EmbedX => row
                .note(diddy_i18n::t!(
                    "FxTwitter receives post IDs. X serves pictures and videos. Both can see your IP address."
                ))
                .switch("embed-x", s.embeds.x, |v, _, cx| {
                    prefs::edit(cx, |s| s.embeds.x = v)
                }),
            Setting::EmbedBluesky => row
                .note(diddy_i18n::t!(
                    "Bluesky receives the handle and post ID and can see your IP address."
                ))
                .switch("embed-bluesky", s.embeds.bluesky, |v, _, cx| {
                    prefs::edit(cx, |s| s.embeds.bluesky = v)
                }),
            Setting::EmbedMastodon => row
                .note(diddy_i18n::t!(
                    "Supported instances receive the post ID and can see your IP address."
                ))
                .switch("embed-mastodon", s.embeds.mastodon, |v, _, cx| {
                    prefs::edit(cx, |s| s.embeds.mastodon = v)
                }),
            Setting::EmbedYouTube => row
                .note(diddy_i18n::t!(
                    "YouTube receives the video ID and can see your IP address when loading titles and thumbnails."
                ))
                .switch("embed-youtube", s.embeds.youtube, |v, _, cx| {
                    prefs::edit(cx, |s| s.embeds.youtube = v)
                }),
            Setting::EmbedTikTok => row
                .note(diddy_i18n::t!(
                    "TikTok receives the public video link and can see your IP address."
                ))
                .switch("embed-tiktok", s.embeds.tiktok, |v, _, cx| {
                    prefs::edit(cx, |s| s.embeds.tiktok = v)
                }),
            Setting::EmbedInstagram => row
                .note(diddy_i18n::t!(
                    "Shows a local link card only. No request goes to Instagram."
                ))
                .switch("embed-instagram", s.embeds.instagram, |v, _, cx| {
                    prefs::edit(cx, |s| s.embeds.instagram = v)
                }),
            Setting::HideMembership => row
                .note(diddy_i18n::t!("No lines about people joining or leaving."))
                .switch("hide-membership", s.hide_membership_events, |v, _, cx| {
                    prefs::edit(cx, |s| s.hide_membership_events = v)
                }),
            Setting::HideProfile => row
                .note(diddy_i18n::t!(
                    "No lines about people changing their name or picture."
                ))
                .switch("hide-profile", s.hide_profile_events, |v, _, cx| {
                    prefs::edit(cx, |s| s.hide_profile_events = v)
                }),
            Setting::ShowHidden => row
                .note(diddy_i18n::t!(
                    "Also shows technical events, which helps when something looks wrong."
                ))
                .switch("show-hidden", s.show_hidden_events, |v, _, cx| {
                    prefs::edit(cx, |s| s.show_hidden_events = v)
                }),
            Setting::Hour24 => row
                .note(diddy_i18n::t!("Shows 14:00 instead of 2:00 PM."))
                .switch("hour24", s.hour24_clock, |v, _, cx| {
                    prefs::edit(cx, |s| s.hour24_clock = v)
                }),
            Setting::DateFormat => {
                let labels = DATE_PRESETS.map(|pattern| {
                    if pattern.is_empty() {
                        diddy_i18n::t!("Custom").to_owned()
                    } else {
                        today_as(pattern)
                    }
                });
                let selected = if self.chat.custom {
                    DATE_PRESETS.len() - 1
                } else {
                    DATE_PRESETS
                        .iter()
                        .position(|pattern| *pattern == s.date_format)
                        .unwrap_or(0)
                };
                let view = cx.weak_entity();
                row.choice(
                    "date-format",
                    Look::Menu,
                    labels,
                    Some(selected),
                    move |index, _, cx| {
                        view.update(cx, |this, cx| {
                            this.chat.custom = DATE_PRESETS[index].is_empty();
                            if !this.chat.custom {
                                prefs::edit(cx, |s| s.date_format = DATE_PRESETS[index].into());
                            }
                            cx.notify();
                        })
                        .ok();
                    },
                )
            }
            _ => return None,
        })
    }

    pub(super) fn chat_page(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        // A phone's system checks the spelling and has one clock for all its apps.
        let own = crate::native::native(cx).is_none();
        let editor: &[Setting] = if own {
            &[
                Setting::EnterNewline,
                Setting::Markdown,
                Setting::SpellCheck,
                Setting::HideActivity,
            ]
        } else {
            &[
                Setting::EnterNewline,
                Setting::Markdown,
                Setting::HideActivity,
            ]
        };
        let mut sections: Vec<_> = [
            (
                diddy_i18n::t!("Messages"),
                &[
                    Setting::MessageLayout,
                    Setting::MessageSpacing,
                    Setting::ReplySwipe,
                    Setting::LegacyColor,
                ][..],
            ),
            (diddy_i18n::t!("Encryption"), &[Setting::MessageTrust][..]),
            (diddy_i18n::t!("Editor"), editor),
            (
                diddy_i18n::t!("Media & Previews"),
                &[
                    Setting::NoAutoLoad,
                    Setting::UrlPreview,
                    Setting::UrlPreviewEncrypted,
                    Setting::EmbedWeb,
                    Setting::EmbedX,
                    Setting::EmbedBluesky,
                    Setting::EmbedMastodon,
                    Setting::EmbedYouTube,
                    Setting::EmbedTikTok,
                    Setting::EmbedInstagram,
                ][..],
            ),
            (
                diddy_i18n::t!("Timeline"),
                &[
                    Setting::HideMembership,
                    Setting::HideProfile,
                    Setting::ShowHidden,
                ][..],
            ),
        ]
        .into_iter()
        .map(|(title, settings)| {
            let rows = self.desktop_rows(settings, window, cx);
            section(title, vec![card(cx, rows)])
        })
        .collect();

        let mut date_time = if own {
            self.desktop_rows(&[Setting::Hour24], window, cx)
        } else {
            Vec::new()
        };
        if self.chat.custom
            && let Some(Row {
                title,
                control: Control::Choice(choice),
                ..
            }) = self.row(Setting::DateFormat, cx)
        {
            let stored = prefs::get(cx).date_format.clone();
            let change = choice.change;
            let select = kit::select(
                cx,
                window,
                choice.id,
                title.clone(),
                &choice.options,
                choice.selected.unwrap_or_default(),
                move |index, window, cx| change(index, window, cx),
            );
            let field = self.custom_date_field(&stored, cx);
            date_time.push(row_with(
                cx,
                title,
                Some(today_as(&stored).into()),
                Some(select),
                field,
            ));
        } else {
            date_time.extend(self.desktop_rows(&[Setting::DateFormat], window, cx));
        }
        sections.push(section(
            diddy_i18n::t!("Date & Time"),
            vec![card(cx, date_time)],
        ));
        sections
    }

    /// The field of a custom date format on a phone, under its options.
    pub(super) fn custom_date_cells(&mut self, cx: &mut Context<Self>) -> Option<Cells> {
        if !self.chat.custom {
            return None;
        }
        let theme = cx.theme().clone();
        let stored = prefs::get(cx).date_format.clone();
        let typed = self.chat.custom_date.read(cx).value().to_owned();
        let changed = custom_date_change(&typed, &stored).is_some();
        let save = cells::word(
            "date-format-save",
            diddy_i18n::t!("Save"),
            changed,
            &theme,
            cx.listener(|this, _, _, cx| this.save_custom_date(cx)),
        );
        let field = cells::field(
            "date-format-field",
            None,
            self.chat.custom_date.clone(),
            End::Own(save),
            &theme,
        );
        let tokens = DATE_TOKENS.iter().map(|(group, tokens)| {
            let tokens = tokens
                .iter()
                .map(|(token, meaning)| format!("{token}: {}", diddy_i18n::text(meaning)));
            format!(
                "{} – {}",
                diddy_i18n::text(group),
                tokens.collect::<Vec<_>>().join(", ")
            )
        });
        Some(
            tokens.fold(
                Cells::titled(diddy_i18n::t!("Custom"))
                    .cell(field)
                    .note(today_as(&typed)),
                Cells::note,
            ),
        )
    }
}

/// What the return key does with "Enter Starts a New Line". On a phone there is a button to send with.
fn newline_text(phone: bool) -> String {
    if phone {
        return diddy_i18n::t!(
            "The return key starts a new line, and the button beside the message sends it."
        )
        .to_owned();
    }
    diddy_i18n::t!(
        "Enter starts a new line, and {{newline_key}} + Enter sends the message.",
        newline_key = if cfg!(target_os = "macos") {
            "⌘"
        } else {
            "Ctrl"
        }
    )
}

/// What the tokens of a custom date format print.
fn date_help(cx: &gpui::App) -> AnyElement {
    let theme = cx.theme();
    h_flex()
        .w_full()
        .flex_wrap()
        .items_start()
        .gap_x(px(24.))
        .gap_y(px(12.))
        .p(px(12.))
        .rounded(crate::theme::radius::CONTROL)
        .bg(theme.background)
        .border_1()
        .border_color(theme.border)
        .children(DATE_TOKENS.iter().map(|(group, tokens)| {
            v_flex()
                .gap(px(2.))
                .child(
                    div()
                        .text_size(fs(12.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(diddy_i18n::text(group)),
                )
                .children(tokens.iter().map(|(token, meaning)| {
                    h_flex().text_size(fs(12.)).child(*token).child(
                        div()
                            .text_color(theme.muted_foreground)
                            .child(format!(": {}", diddy_i18n::text(meaning))),
                    )
                }))
        }))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_verified_devices_text_warns_and_says_when_it_applies() {
        let text = message_trust_description(true, true, true);
        assert!(text.contains("you cannot send messages"));
        assert!(text.ends_with("open it again."));
        let text = message_trust_description(false, false, true);
        assert!(text.starts_with("Off:"));
        assert!(!text.contains("cannot send") && !text.contains("open it again"));
    }

    #[test]
    fn every_listed_date_token_is_one() {
        for (token, _) in DATE_TOKENS.iter().flat_map(|(_, tokens)| *tokens) {
            assert_ne!(format_date(token, 2026, 3, 5, 4), *token, "{token}");
        }
    }

    #[test]
    fn activity_is_hidden_only_when_both_are_off() {
        assert!(hides_activity(false, false));
        assert!(!hides_activity(true, false));
        assert!(!hides_activity(false, true));
        assert!(!hides_activity(true, true));
    }

    #[test]
    fn save_takes_a_changed_non_empty_pattern() {
        assert_eq!(
            custom_date_change("DD.MM.YYYY", "D MMM YYYY").as_deref(),
            Some("DD.MM.YYYY")
        );
        assert_eq!(
            custom_date_change("  DD.MM  ", "D").as_deref(),
            Some("DD.MM")
        );
        assert_eq!(custom_date_change("D MMM YYYY", "D MMM YYYY"), None);
        assert_eq!(custom_date_change("   ", "D MMM YYYY"), None);
    }
}
