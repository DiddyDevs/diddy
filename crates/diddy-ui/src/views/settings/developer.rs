//! Settings → Developer Tools: the switch, and with it on the account data
//! editor.

use gpui::prelude::*;
use gpui::{AnyElement, Context, Entity, SharedString, Window, div, px};

use super::SettingsView;
use super::kit::{self, Tone, button, card, error_line, fs, row, row_with, section, switch_row};
use crate::components::{InputEvent, TextInput, h_flex, v_flex};
use crate::settings as prefs;
use crate::theme::ActiveTheme as _;

pub struct DeveloperState {
    event_type: Entity<TextInput>,
    /// Types of the account's global account data, once listed.
    types: Option<Result<Vec<String>, SharedString>>,
    /// The text of the event being read.
    shown: Option<Result<Option<String>, SharedString>>,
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
            types: None,
            shown: None,
        }
    }
}

impl SettingsView {
    fn read_account_data(&mut self, cx: &mut Context<Self>) {
        let event_type = self.developer.event_type.read(cx).value().trim().to_owned();
        if event_type.is_empty() {
            return;
        }
        let core = self.state.read(cx).core().clone();
        let types = core.account_data_types(None);
        let data = core.account_data(None, event_type);
        cx.spawn(async move |this, cx| {
            let types = types.await;
            let data = data.await;
            this.update(cx, |this, cx| {
                this.developer.types = Some(types.map_err(|e| format!("{e:#}").into()));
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
        let theme = cx.theme().clone();
        let s = prefs::current(cx);
        let mut sections = vec![section(
            "Options",
            vec![card(
                cx,
                vec![switch_row(
                    cx,
                    "developer-tools",
                    "Enable Developer Tools",
                    None,
                    s.developer_tools,
                    |v, _, cx| prefs::edit(cx, |s| s.developer_tools = v),
                )],
            )],
        )];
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
            let _ = &theme;
            sections.push(section("Account Data", vec![card(cx, rows)]));
            let _ = v_flex();
        }
        sections
    }
}
