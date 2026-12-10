//! Settings → Chat: messages, timeline, media, editor and date and time.

use chrono::{Datelike, Local};
use diddy_core::settings::{MessageLayout, MessageSpacing, format_date};
use gpui::prelude::*;
use gpui::{AnyElement, Context, SharedString, Window};

use super::SettingsView;
use super::kit::{self, card, row, row_with, section, segmented, switch_row};
use crate::components::{InputEvent, TextInput};
use crate::settings as prefs;

/// The presets of "Date Format"; the empty one is "Custom".
pub const DATE_PRESETS: [&str; 6] = [
    "D MMM YYYY",
    "DD/MM/YYYY",
    "MM/DD/YYYY",
    "YYYY/MM/DD",
    "YYYY-MM-DD",
    "",
];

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
        cx.subscribe(&custom_date, |_, input, event: &InputEvent, cx| {
            if let InputEvent::Change = event {
                let pattern = input.read(cx).value().to_owned();
                if !pattern.trim().is_empty() {
                    prefs::edit(cx, |s| s.date_format = pattern);
                }
                cx.notify();
            }
        })
        .detach();
        let stored = prefs::current(cx).date_format;
        let custom = !DATE_PRESETS.contains(&stored.as_str());
        custom_date.update(cx, |input, cx| input.set_value(stored, window, cx));
        Self {
            custom_date,
            custom,
        }
    }
}

impl SettingsView {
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
                row(cx, "Message Layout", None, Some(layout)),
                row(cx, "Message Spacing", None, Some(spacing)),
                switch_row(
                    cx,
                    "legacy-color",
                    "Legacy Username Color",
                    None,
                    s.legacy_username_color,
                    |v, _, cx| prefs::edit(cx, |s| s.legacy_username_color = v),
                ),
            ],
        );
        let messages = section(
            "Messages",
            vec![messages, kit::not_applied(cx, "These options are")],
        );
        let timeline = card(
            cx,
            vec![
                switch_row(
                    cx,
                    "hide-membership",
                    "Hide Membership Change",
                    None,
                    s.hide_membership_events,
                    |v, _, cx| prefs::edit(cx, |s| s.hide_membership_events = v),
                ),
                switch_row(
                    cx,
                    "hide-profile",
                    "Hide Profile Change",
                    None,
                    s.hide_profile_events,
                    |v, _, cx| prefs::edit(cx, |s| s.hide_profile_events = v),
                ),
                switch_row(
                    cx,
                    "show-hidden",
                    "Show Hidden Events",
                    None,
                    s.show_hidden_events,
                    |v, _, cx| prefs::edit(cx, |s| s.show_hidden_events = v),
                ),
            ],
        );
        let timeline = section(
            "Timeline",
            vec![timeline, kit::not_applied(cx, "These options are")],
        );
        let media = card(
            cx,
            vec![
                switch_row(
                    cx,
                    "no-autoload",
                    "Disable Media Auto Load",
                    None,
                    !s.media_auto_load,
                    |v, _, cx| prefs::edit(cx, |s| s.media_auto_load = !v),
                ),
                switch_row(
                    cx,
                    "url-preview",
                    "Url Preview",
                    Some("Cards and pictures under links."),
                    s.url_preview,
                    |v, _, cx| prefs::edit(cx, |s| s.url_preview = v),
                ),
                switch_row(
                    cx,
                    "url-preview-enc",
                    "Url Preview in Encrypted Room",
                    None,
                    s.url_preview_encrypted,
                    |v, _, cx| prefs::edit(cx, |s| s.url_preview_encrypted = v),
                ),
            ],
        );
        let media = section(
            "Media & Previews",
            vec![media, kit::not_applied(cx, "These options are")],
        );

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
                    "ENTER for Newline",
                    Some(&format!(
                        "Use {newline_key} + ENTER to send message and ENTER for newline."
                    )),
                    s.enter_for_newline,
                    |v, _, cx| prefs::edit(cx, |s| s.enter_for_newline = v),
                ),
                switch_row(
                    cx,
                    "markdown",
                    "Markdown Formatting",
                    None,
                    s.markdown_formatting,
                    |v, _, cx| prefs::edit(cx, |s| s.markdown_formatting = v),
                ),
                switch_row(
                    cx,
                    "spell-check",
                    "Spell Checking",
                    Some("Underline misspelled words while you type."),
                    s.spell_check,
                    |v, _, cx| prefs::edit(cx, |s| s.spell_check = v),
                ),
                switch_row(
                    cx,
                    "send-typing",
                    "Send Typing Notifications",
                    Some("Let others see when you are typing."),
                    s.send_typing_notifications,
                    |v, _, cx| prefs::edit(cx, |s| s.send_typing_notifications = v),
                ),
                switch_row(
                    cx,
                    "send-receipts",
                    "Send Read Receipts",
                    Some("Let others see which messages you have read."),
                    s.send_read_receipts,
                    |v, _, cx| prefs::edit(cx, |s| s.send_read_receipts = v),
                ),
            ],
        );
        let editor = section(
            "Editor",
            vec![
                editor,
                kit::not_applied(cx, "ENTER for Newline and Markdown Formatting are"),
            ],
        );

        // Date and time.
        let custom = self.chat.custom;
        let labels: Vec<SharedString> = DATE_PRESETS
            .iter()
            .map(|pattern| {
                if pattern.is_empty() {
                    "Custom".into()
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
            let field = kit::field(cx, self.chat.custom_date.clone());
            row_with(
                cx,
                "Date Format",
                Some(today_as(&s.date_format).into()),
                Some(date_select),
                field,
            )
        } else {
            row(cx, "Date Format", None, Some(date_select))
        };
        let date_time = card(
            cx,
            vec![
                switch_row(
                    cx,
                    "hour24",
                    "24-Hour Time Format",
                    None,
                    s.hour24_clock,
                    |v, _, cx| prefs::edit(cx, |s| s.hour24_clock = v),
                ),
                date_row,
            ],
        );
        let date_time = section(
            "Date & Time",
            vec![date_time, kit::not_applied(cx, "The date format is")],
        );
        vec![messages, timeline, media, editor, date_time]
    }
}
