//! Settings → Developer Tools: the switch, and with it on the account data
//! editor.

use gpui::prelude::*;
use gpui::{AnyElement, ClipboardItem, Context, Entity, SharedString, Window, div, px};

use super::SettingsView;
use super::kit::{self, Tone, button, card, error_line, fs, row, row_with, section, switch_row};
use crate::components::{InputEvent, TextInput, h_flex};
use crate::settings as prefs;

pub struct DeveloperState {
    event_type: Entity<TextInput>,
    /// The text of the event being read.
    shown: Option<Result<Option<String>, SharedString>>,
    /// Why "Copy" could not read the access token.
    token_error: Option<SharedString>,
}

impl DeveloperState {
    pub fn new(window: &mut Window, cx: &mut Context<SettingsView>) -> Self {
        let event_type = cx.new(|cx| {
            TextInput::new(window, cx)
                .placeholder("m.push_rules")
                .bare(true)
                .text_size(13.)
        });
        cx.subscribe_in(
            &event_type,
            window,
            |this, _, event: &InputEvent, _, cx| match event {
                InputEvent::PressEnter { .. } => this.read_account_data(cx),
                InputEvent::Change => cx.notify(),
                _ => {}
            },
        )
        .detach();
        Self {
            event_type,
            shown: None,
            token_error: None,
        }
    }
}

impl SettingsView {
    fn copy_access_token(&mut self, cx: &mut Context<Self>) {
        self.developer.token_error = None;
        let token = self.state.read(cx).core().access_token();
        cx.spawn(async move |this, cx| {
            let token = token.await;
            this.update(cx, |this, cx| {
                match token {
                    Ok(token) => cx.write_to_clipboard(ClipboardItem::new_string(token)),
                    Err(e) => {
                        this.developer.token_error =
                            Some(format!("The access token could not be read: {e:#}").into())
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn read_account_data(&mut self, cx: &mut Context<Self>) {
        let event_type = self.developer.event_type.read(cx).value().trim().to_owned();
        if event_type.is_empty() {
            return;
        }
        let data = self.state.read(cx).core().account_data(None, event_type);
        cx.spawn(async move |this, cx| {
            let data = data.await;
            this.update(cx, |this, cx| {
                this.developer.shown = Some(data.map_err(|e| format!("{e:#}").into()));
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn developer_page(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let s = prefs::current(cx);
        let mut options = vec![switch_row(
            cx,
            "developer-tools",
            "Enable Developer Tools",
            None,
            s.developer_tools,
            |v, _, cx| prefs::edit(cx, |s| s.developer_tools = v),
        )];
        if s.developer_tools {
            let copy = kit::pill(
                cx,
                "copy-access-token",
                "Copy",
                Tone::Secondary,
                cx.listener(|this, _, _, cx| this.copy_access_token(cx)),
            )
            .into_any_element();
            let description = Some("Copy access token to clipboard.".into());
            options.push(match &self.developer.token_error {
                Some(error) => row_with(
                    cx,
                    "Access Token",
                    description,
                    Some(copy),
                    error_line(cx, error.clone()),
                ),
                None => row(cx, "Access Token", description, Some(copy)),
            });
        }
        let mut sections = vec![section("Options", vec![card(cx, options)])];
        if s.developer_tools {
            let read = button(
                cx,
                "read-account-data",
                "Open",
                Tone::Secondary,
                cx.listener(|this, _, _, cx| this.read_account_data(cx)),
            );
            let mut rows = vec![row_with(
                cx,
                "Event type",
                Some("The type of an account data event, such as m.push_rules.".into()),
                None,
                h_flex()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .child(kit::field(cx, self.developer.event_type.clone())),
                    )
                    .child(read)
                    .into_any_element(),
            )];
            match &self.developer.shown {
                Some(Ok(Some(json))) => rows.push(
                    div()
                        .w_full()
                        .px(px(16.))
                        .py(px(12.))
                        .font_family(crate::assets::MONO_FONT)
                        .text_size(fs(12.))
                        .child(json.clone())
                        .into_any_element(),
                ),
                Some(Ok(None)) => rows.push(row(cx, "No such event.", None, None)),
                Some(Err(error)) => rows.push(
                    div()
                        .px(px(16.))
                        .py(px(12.))
                        .child(error_line(cx, error.clone()))
                        .into_any_element(),
                ),
                None => {}
            }
            sections.push(section("Account Data", vec![card(cx, rows)]));
        }
        sections
    }
}
