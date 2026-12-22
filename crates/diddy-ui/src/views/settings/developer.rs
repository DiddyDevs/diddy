//! Settings → Developer Tools: the switch, and with it on the startup time and
//! memory indicator, the access token and the account data editor: open an
//! event by type or from the list, edit its JSON and save it (a new type
//! creates the event).

use gpui::prelude::*;
use gpui::{AnyElement, ClipboardItem, Context, Entity, SharedString, Window, div, px};

use super::SettingsView;
use super::kit::{
    self, Tone, button, card, error_line, fs, pill, row, row_with, section, switch_row,
};
use crate::components::{InputEvent, TextInput, h_flex, v_flex};
use crate::settings as prefs;
use crate::theme::ActiveTheme as _;

pub struct DeveloperState {
    event_type: Entity<TextInput>,
    /// The JSON content of the open event, editable.
    content: Entity<TextInput>,
    /// The event open in the editor.
    open: Option<OpenEvent>,
    /// Why the event could not be read.
    read_error: Option<SharedString>,
    /// The outcome of the last save of the open event.
    saved: Option<Result<(), SharedString>>,
    /// The account's event types, once listed.
    types: Option<Result<Vec<String>, SharedString>>,
    /// Why "Copy" could not read the access token.
    token_error: Option<SharedString>,
}

/// An account data event open in the editor.
struct OpenEvent {
    event_type: String,
    /// The account has the event; saving would otherwise create it.
    exists: bool,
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
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter { .. } => this.read_account_data(window, cx),
                InputEvent::Change => cx.notify(),
                _ => {}
            },
        )
        .detach();
        let content = cx.new(|cx| {
            TextInput::new(window, cx)
                .multiline(true)
                .bare(true)
                .text_size(12.)
        });
        cx.subscribe_in(&content, window, |this, _, event: &InputEvent, _, cx| {
            if matches!(event, InputEvent::Change) {
                this.developer.saved = None;
                cx.notify();
            }
        })
        .detach();
        Self {
            event_type,
            content,
            open: None,
            read_error: None,
            saved: None,
            types: None,
            token_error: None,
        }
    }
}

/// What the editor says about the open event.
fn editor_hint(exists: bool) -> &'static str {
    if exists {
        diddy_i18n::t!("Edit the JSON content and save it. Shift+Enter starts a new line.")
    } else {
        diddy_i18n::t!("The account has no such event yet. Saving creates it.")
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
                        this.developer.token_error = Some(
                            diddy_i18n::t!(
                                "The access token could not be read: {{error}}",
                                error = format!("{:#}", e)
                            )
                            .into(),
                        )
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn read_account_data(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let event_type = self.developer.event_type.read(cx).value().trim().to_owned();
        if event_type.is_empty() {
            return;
        }
        self.developer.read_error = None;
        self.developer.saved = None;
        let data = self
            .state
            .read(cx)
            .core()
            .account_data(None, event_type.clone());
        cx.spawn_in(window, async move |this, cx| {
            let data = data.await;
            this.update_in(cx, |this, window, cx| {
                let developer = &mut this.developer;
                match data {
                    Ok(json) => {
                        developer.open = Some(OpenEvent {
                            event_type,
                            exists: json.is_some(),
                        });
                        let json = json.unwrap_or_else(|| "{}".to_owned());
                        developer
                            .content
                            .update(cx, |input, cx| input.set_value(json, window, cx));
                    }
                    Err(e) => {
                        developer.open = None;
                        developer.read_error = Some(format!("{e:#}").into());
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Opens one of the listed event types.
    fn open_account_data(
        &mut self,
        event_type: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.developer
            .event_type
            .update(cx, |input, cx| input.set_value(event_type, window, cx));
        self.read_account_data(window, cx);
    }

    fn save_account_data(&mut self, cx: &mut Context<Self>) {
        let Some(open) = &self.developer.open else {
            return;
        };
        self.developer.saved = None;
        let content = self.developer.content.read(cx).value().to_owned();
        let save =
            self.state
                .read(cx)
                .core()
                .set_account_data(None, open.event_type.clone(), content);
        cx.spawn(async move |this, cx| {
            let saved = save.await;
            this.update(cx, |this, cx| {
                let created = saved.is_ok()
                    && this
                        .developer
                        .open
                        .as_ref()
                        .is_some_and(|open| !open.exists);
                if saved.is_ok()
                    && let Some(open) = &mut this.developer.open
                {
                    open.exists = true;
                }
                this.developer.saved = Some(saved.map_err(|e| format!("{e:#}").into()));
                if created && this.developer.types.is_some() {
                    this.list_account_data(cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn list_account_data(&mut self, cx: &mut Context<Self>) {
        let types = self.state.read(cx).core().account_data_types(None);
        cx.spawn(async move |this, cx| {
            let types = types.await;
            this.update(cx, |this, cx| {
                this.developer.types = Some(types.map_err(|e| format!("{e:#}").into()));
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
            diddy_i18n::t!("Enable Developer Tools"),
            None,
            s.developer_tools,
            |v, _, cx| prefs::edit(cx, |s| s.developer_tools = v),
        )];
        if s.developer_tools {
            options.push(switch_row(
                cx,
                "startup-stats",
                diddy_i18n::t!("Startup Time & Memory"),
                Some(diddy_i18n::t!(
                    "Show how fast Diddy started and how much memory it uses in the bottom-right corner."
                )),
                s.show_startup_stats,
                |v, _, cx| prefs::edit(cx, |s| s.show_startup_stats = v),
            ));
            let copy = kit::pill(
                cx,
                "copy-access-token",
                diddy_i18n::t!("Copy"),
                Tone::Secondary,
                cx.listener(|this, _, _, cx| this.copy_access_token(cx)),
            )
            .into_any_element();
            let description = Some(diddy_i18n::t!("Copy access token to clipboard.").into());
            options.push(match &self.developer.token_error {
                Some(error) => row_with(
                    cx,
                    diddy_i18n::t!("Access Token"),
                    description,
                    Some(copy),
                    error_line(cx, error.clone()),
                ),
                None => row(cx, diddy_i18n::t!("Access Token"), description, Some(copy)),
            });
        }
        let mut sections = vec![section(diddy_i18n::t!("Options"), vec![card(cx, options)])];
        if s.developer_tools {
            let read = button(
                cx,
                "read-account-data",
                diddy_i18n::t!("Open"),
                Tone::Secondary,
                cx.listener(|this, _, window, cx| this.read_account_data(window, cx)),
            );
            let mut rows = vec![row_with(
                cx,
                diddy_i18n::t!("Event type"),
                Some(
                    diddy_i18n::t!("The type of an account data event, such as m.push_rules.")
                        .into(),
                ),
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
            if let Some(error) = &self.developer.read_error {
                rows.push(
                    div()
                        .px(px(16.))
                        .py(px(12.))
                        .child(error_line(cx, error.clone()))
                        .into_any_element(),
                );
            }
            if let Some(open) = &self.developer.open {
                let save = button(
                    cx,
                    "save-account-data",
                    diddy_i18n::t!("Save"),
                    Tone::Primary,
                    cx.listener(|this, _, _, cx| this.save_account_data(cx)),
                )
                .into_any_element();
                let editor = div()
                    .w_full()
                    .min_h(px(160.))
                    .px(px(12.))
                    .py(px(10.))
                    .rounded(px(8.))
                    .bg(cx.theme().secondary)
                    .font_family(crate::assets::MONO_FONT)
                    .text_size(fs(12.))
                    .child(self.developer.content.clone());
                let below = v_flex()
                    .gap(px(8.))
                    .child(editor)
                    .when_some(self.developer.saved.clone(), |el, saved| {
                        el.child(match saved {
                            Ok(()) => kit::hint(cx, diddy_i18n::t!("Saved.")),
                            Err(error) => error_line(cx, error),
                        })
                    })
                    .into_any_element();
                rows.push(row_with(
                    cx,
                    open.event_type.clone(),
                    Some(editor_hint(open.exists).into()),
                    Some(save),
                    below,
                ));
            }
            sections.push(section(
                diddy_i18n::t!("Account Data"),
                vec![card(cx, rows)],
            ));

            let list = pill(
                cx,
                "list-account-data",
                if self.developer.types.is_some() {
                    diddy_i18n::t!("Refresh")
                } else {
                    diddy_i18n::t!("List")
                },
                Tone::Secondary,
                cx.listener(|this, _, _, cx| this.list_account_data(cx)),
            )
            .into_any_element();
            let mut type_rows = vec![row(
                cx,
                diddy_i18n::t!("Event types"),
                Some(diddy_i18n::t!("All global account data events of the account.").into()),
                Some(list),
            )];
            match &self.developer.types {
                Some(Ok(types)) if types.is_empty() => type_rows.push(row(
                    cx,
                    diddy_i18n::t!("The account has no account data."),
                    None,
                    None,
                )),
                Some(Ok(types)) => {
                    for (index, event_type) in types.iter().enumerate() {
                        let opened = event_type.clone();
                        type_rows.push(row(
                            cx,
                            event_type.clone(),
                            None,
                            Some(
                                pill(
                                    cx,
                                    ("open-account-data", index),
                                    diddy_i18n::t!("Open"),
                                    Tone::Secondary,
                                    cx.listener(move |this, _, window, cx| {
                                        this.open_account_data(opened.clone(), window, cx)
                                    }),
                                )
                                .into_any_element(),
                            ),
                        ));
                    }
                }
                Some(Err(error)) => type_rows.push(
                    div()
                        .px(px(16.))
                        .py(px(12.))
                        .child(error_line(cx, error.clone()))
                        .into_any_element(),
                ),
                None => {}
            }
            sections.push(section(
                diddy_i18n::t!("Account Data Types"),
                vec![card(cx, type_rows)],
            ));
        }
        sections
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_hint_says_whether_saving_creates_the_event() {
        assert!(editor_hint(true).starts_with("Edit the JSON content"));
        assert_eq!(
            editor_hint(false),
            "The account has no such event yet. Saving creates it."
        );
    }
}
