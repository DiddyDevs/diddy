//! Settings → Chat: messages, timeline, media, editor and date and time.

use chrono::{Datelike, Local};
use diddy_core::settings::{MessageLayout, MessageSpacing, format_date};
use gpui::prelude::*;
use gpui::{AnyElement, Context, FontWeight, SharedString, Window, deferred, div, px};

use super::SettingsView;
use super::kit::{self, Tone, card, fs, row, row_with, section, segmented, switch_row};
use crate::components::{InputEvent, TextInput, h_flex, v_flex};
use crate::icons::Icon;
use crate::settings as prefs;
use crate::theme::ActiveTheme as _;

/// The presets of "Date Format"; the empty one is "Custom".
pub const DATE_PRESETS: [&str; 6] = [
    "D MMM YYYY",
    "DD/MM/YYYY",
    "MM/DD/YYYY",
    "YYYY/MM/DD",
    "YYYY-MM-DD",
    "",
];

/// What "Url Preview" says is contacted: in rooms without encryption the
/// homeserver, for posts on X FxTwitter.
pub(crate) const URL_PREVIEW_TEXT: &str = diddy_i18n::t_mark!(
    "Cards and pictures under links. In rooms that are not encrypted your homeserver loads the page. Links to posts on X are loaded from FxTwitter, an outside service."
);

/// What "Url Preview in Encrypted Room" says is contacted. It is on unless
/// turned off here (or on another device that shares this setting).
pub(crate) const URL_PREVIEW_ENCRYPTED_TEXT: &str = diddy_i18n::t_mark!(
    "On unless you turn it off. Diddy loads the linked site itself, so that site sees this device's network address; the link is not sent to your homeserver. Links to posts on X are loaded from FxTwitter, an outside service."
);

/// Today formatted with `pattern`.
pub fn today_as(pattern: &str) -> String {
    let today = Local::now().date_naive();
    format_date(
        pattern,
        today.year(),
        today.month(),
        today.day(),
        today.weekday().num_days_from_sunday(),
    )
}

pub struct ChatState {
    custom_date: gpui::Entity<TextInput>,
    /// The "Custom" preset is chosen, whatever the stored pattern looks like.
    custom: bool,
}

impl ChatState {
    pub fn new(window: &mut Window, cx: &mut Context<SettingsView>) -> Self {
        let custom_date = cx.new(|cx| TextInput::new(window, cx).placeholder("D MMM YYYY"));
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
        }
    }
}

/// Whether "Hide Typing & Read Receipts" shows as on: only when neither is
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
pub const DATE_TOKENS: [(&str, &[(&str, &str)]); 4] = [
    (
        diddy_i18n::t_mark!("Year"),
        &[
            ("YY", diddy_i18n::t_mark!("Two-digit year")),
            ("YYYY", diddy_i18n::t_mark!("Four-digit year")),
        ],
    ),
    (
        diddy_i18n::t_mark!("Month"),
        &[
            ("M", diddy_i18n::t_mark!("The month")),
            ("MM", diddy_i18n::t_mark!("Two-digit month")),
            ("MMM", diddy_i18n::t_mark!("Short month name")),
            ("MMMM", diddy_i18n::t_mark!("Full month name")),
        ],
    ),
    (
        diddy_i18n::t_mark!("Day of the Month"),
        &[
            ("D", diddy_i18n::t_mark!("Day of the month")),
            ("DD", diddy_i18n::t_mark!("Two-digit day of the month")),
        ],
    ),
    (
        diddy_i18n::t_mark!("Day of the Week"),
        &[
            ("d", diddy_i18n::t_mark!("Day of the week (Sunday = 0)")),
            ("dd", diddy_i18n::t_mark!("Two-letter day name")),
            ("ddd", diddy_i18n::t_mark!("Short day name")),
            ("dddd", diddy_i18n::t_mark!("Full day name")),
        ],
    ),
];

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
    /// reset) button inside and Save after it.
    fn custom_date_field(
        &mut self,
        stored: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let typed = self.chat.custom_date.read(cx).value().to_owned();
        let changed = custom_date_change(&typed, stored).is_some();
        let edited = typed.trim() != stored;
        let inner_button = if edited {
            kit::icon_square(cx, "date-format-reset", Icon::Cross)
                .size(px(24.))
                .on_click(cx.listener(|this, _, window, cx| this.reset_custom_date(window, cx)))
                .into_any_element()
        } else {
            date_help(cx, window)
        };
        let input = h_flex()
            .w_full()
            .gap(px(8.))
            .child(div().flex_1().child(self.chat.custom_date.clone()))
            .child(inner_button);
        let save = if changed {
            kit::button(
                cx,
                "date-format-save",
                diddy_i18n::t!("Save"),
                Tone::Primary,
                cx.listener(|this, _, _, cx| this.save_custom_date(cx)),
            )
        } else {
            kit::disabled_button(
                cx,
                "date-format-save",
                diddy_i18n::t!("Save"),
                Tone::Secondary,
            )
        };
        h_flex()
            .w_full()
            .gap(px(8.))
            .child(
                div()
                    .flex_1()
                    .child(kit::field_with(cx, self.chat.custom_date.clone(), input)),
            )
            .child(save.h(px(40.)))
            .into_any_element()
    }

    pub(super) fn chat_page(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let s = prefs::current(cx);

        let layout = segmented(
            cx,
            "message-layout",
            &MessageLayout::ALL.map(MessageLayout::label),
            MessageLayout::ALL
                .iter()
                .position(|l| *l == s.message_layout)
                .unwrap_or(0),
            |index, _, cx| prefs::edit(cx, |s| s.message_layout = MessageLayout::ALL[index]),
        );
        let spacing_options: Vec<SharedString> = MessageSpacing::ALL
            .iter()
            .map(|spacing| spacing.label().into())
            .collect();
        let spacing = kit::select(
            cx,
            window,
            "message-spacing",
            &spacing_options,
            MessageSpacing::ALL
                .iter()
                .position(|v| *v == s.message_spacing)
                .unwrap_or(3),
            |index, _, cx| prefs::edit(cx, |s| s.message_spacing = MessageSpacing::ALL[index]),
        );

        let messages = card(
            cx,
            vec![
                row(cx, diddy_i18n::t!("Message Layout"), None, Some(layout)),
                row(cx, diddy_i18n::t!("Message Spacing"), None, Some(spacing)),
                switch_row(
                    cx,
                    "legacy-color",
                    diddy_i18n::t!("Legacy Username Color"),
                    None,
                    s.legacy_username_color,
                    |v, _, cx| prefs::edit(cx, |s| s.legacy_username_color = v),
                ),
            ],
        );
        let messages = section(diddy_i18n::t!("Messages"), vec![messages]);
        let timeline = card(
            cx,
            vec![
                switch_row(
                    cx,
                    "hide-membership",
                    diddy_i18n::t!("Hide Membership Change"),
                    None,
                    s.hide_membership_events,
                    |v, _, cx| prefs::edit(cx, |s| s.hide_membership_events = v),
                ),
                switch_row(
                    cx,
                    "hide-profile",
                    diddy_i18n::t!("Hide Profile Change"),
                    None,
                    s.hide_profile_events,
                    |v, _, cx| prefs::edit(cx, |s| s.hide_profile_events = v),
                ),
                switch_row(
                    cx,
                    "show-hidden",
                    diddy_i18n::t!("Show Hidden Events"),
                    None,
                    s.show_hidden_events,
                    |v, _, cx| prefs::edit(cx, |s| s.show_hidden_events = v),
                ),
            ],
        );
        let timeline = section(diddy_i18n::t!("Timeline"), vec![timeline]);
        let media = card(
            cx,
            vec![
                switch_row(
                    cx,
                    "no-autoload",
                    diddy_i18n::t!("Disable Media Auto Load"),
                    None,
                    !s.media_auto_load,
                    |v, _, cx| prefs::edit(cx, |s| s.media_auto_load = !v),
                ),
                switch_row(
                    cx,
                    "url-preview",
                    diddy_i18n::t!("Url Preview"),
                    Some(diddy_i18n::text(URL_PREVIEW_TEXT)),
                    s.url_preview,
                    |v, _, cx| prefs::edit(cx, |s| s.url_preview = v),
                ),
                switch_row(
                    cx,
                    "url-preview-enc",
                    diddy_i18n::t!("Url Preview in Encrypted Room"),
                    Some(diddy_i18n::text(URL_PREVIEW_ENCRYPTED_TEXT)),
                    s.url_preview_encrypted,
                    |v, _, cx| prefs::edit(cx, |s| s.url_preview_encrypted = v),
                ),
            ],
        );
        let media = section(diddy_i18n::t!("Media & Previews"), vec![media]);

        let newline_key = if cfg!(target_os = "macos") {
            "⌘"
        } else {
            "Ctrl"
        };
        let editor = card(
            cx,
            vec![
                switch_row(
                    cx,
                    "enter-newline",
                    diddy_i18n::t!("ENTER for Newline"),
                    Some(&diddy_i18n::t!(
                        "Use {{newline_key}} + ENTER to send message and ENTER for newline.",
                        newline_key = newline_key
                    )),
                    s.enter_for_newline,
                    |v, _, cx| prefs::edit(cx, |s| s.enter_for_newline = v),
                ),
                switch_row(
                    cx,
                    "markdown",
                    diddy_i18n::t!("Markdown Formatting"),
                    None,
                    s.markdown_formatting,
                    |v, _, cx| prefs::edit(cx, |s| s.markdown_formatting = v),
                ),
                switch_row(
                    cx,
                    "spell-check",
                    diddy_i18n::t!("Spell Checking"),
                    Some(diddy_i18n::t!("Underline misspelled words while you type.")),
                    s.spell_check,
                    |v, _, cx| prefs::edit(cx, |s| s.spell_check = v),
                ),
                switch_row(
                    cx,
                    "hide-activity",
                    diddy_i18n::t!("Hide Typing & Read Receipts"),
                    Some(diddy_i18n::t!(
                        "Turn off both typing status and read receipts to keep your activity private."
                    )),
                    hides_activity(s.send_typing_notifications, s.send_read_receipts),
                    |hide, _, cx| {
                        prefs::edit(cx, |s| {
                            s.send_typing_notifications = !hide;
                            s.send_read_receipts = !hide;
                        })
                    },
                ),
            ],
        );
        let editor = section(diddy_i18n::t!("Editor"), vec![editor]);

        // Date and time.
        let custom = self.chat.custom;
        let labels: Vec<SharedString> = DATE_PRESETS
            .iter()
            .map(|pattern| {
                if pattern.is_empty() {
                    diddy_i18n::t!("Custom").into()
                } else {
                    today_as(pattern).into()
                }
            })
            .collect();
        let selected = if custom {
            DATE_PRESETS.len() - 1
        } else {
            DATE_PRESETS
                .iter()
                .position(|pattern| *pattern == s.date_format)
                .unwrap_or(0)
        };
        let view = cx.weak_entity();
        let date_select = kit::select(
            cx,
            window,
            "date-format",
            &labels,
            selected,
            move |index, _, cx| {
                view.update(cx, |this, cx| {
                    if DATE_PRESETS[index].is_empty() {
                        this.chat.custom = true;
                    } else {
                        this.chat.custom = false;
                        prefs::edit(cx, |s| s.date_format = DATE_PRESETS[index].into());
                    }
                    cx.notify();
                })
                .ok();
            },
        );
        let date_row = if custom {
            let field = self.custom_date_field(&s.date_format, window, cx);
            row_with(
                cx,
                diddy_i18n::t!("Date Format"),
                Some(today_as(&s.date_format).into()),
                Some(date_select),
                field,
            )
        } else {
            row(cx, diddy_i18n::t!("Date Format"), None, Some(date_select))
        };
        let date_time = card(
            cx,
            vec![
                switch_row(
                    cx,
                    "hour24",
                    diddy_i18n::t!("24-Hour Time Format"),
                    None,
                    s.hour24_clock,
                    |v, _, cx| prefs::edit(cx, |s| s.hour24_clock = v),
                ),
                date_row,
            ],
        );
        let date_time = section(diddy_i18n::t!("Date & Time"), vec![date_time]);
        vec![messages, timeline, media, editor, date_time]
    }
}

/// The info button inside the custom date field and the "Formatting" menu
/// it opens above itself.
fn date_help(cx: &mut gpui::App, window: &mut Window) -> AnyElement {
    let open = window.use_keyed_state("date-format-help", cx, |_, _| false);
    let is_open = *open.read(cx);
    let theme = cx.theme().clone();
    let toggle = open.clone();
    let close = open.clone();
    div()
        .relative()
        .flex_none()
        .child(
            kit::icon_square(cx, "date-format-help-button", Icon::Info)
                .size(px(24.))
                .opacity(if is_open { 1. } else { 0.6 })
                .on_click(move |_, _, cx| {
                    toggle.update(cx, |open, cx| {
                        *open = !*open;
                        cx.notify();
                    })
                }),
        )
        .when(is_open, |el| {
            el.child(deferred(
                v_flex()
                    .absolute()
                    .bottom(px(32.))
                    .right_0()
                    .w(px(220.))
                    .max_h(px(420.))
                    .p(px(8.))
                    .gap(px(8.))
                    .rounded(px(10.))
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.popover)
                    .shadow_lg()
                    .occlude()
                    .on_mouse_down_out(move |_, _, cx| {
                        close.update(cx, |open, cx| {
                            *open = false;
                            cx.notify();
                        })
                    })
                    .child(
                        div()
                            .px(px(4.))
                            .text_size(fs(12.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(diddy_i18n::t!("Formatting")),
                    )
                    .children(DATE_TOKENS.iter().map(|(group, tokens)| {
                        v_flex()
                            .px(px(4.))
                            .gap(px(4.))
                            .child(
                                div()
                                    .text_size(fs(12.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(diddy_i18n::text(group)),
                            )
                            .children(tokens.iter().map(|(token, meaning)| {
                                h_flex().text_size(fs(13.)).child(*token).child(
                                    div()
                                        .text_color(theme.muted_foreground)
                                        .child(format!(": {}", diddy_i18n::text(meaning))),
                                )
                            }))
                    })),
            ))
        })
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_preview_texts_name_what_is_contacted() {
        for text in [URL_PREVIEW_TEXT, URL_PREVIEW_ENCRYPTED_TEXT] {
            assert!(text.contains("FxTwitter"), "{text}");
        }
        assert!(URL_PREVIEW_TEXT.contains("homeserver"));
        assert!(URL_PREVIEW_ENCRYPTED_TEXT.contains("linked site"));
        assert!(URL_PREVIEW_ENCRYPTED_TEXT.contains("not sent to your homeserver"));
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
