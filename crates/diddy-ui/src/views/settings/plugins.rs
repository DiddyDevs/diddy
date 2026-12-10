//! Settings → Plugins. The plugin system itself is #107 (draft PR #8:
//! sandboxed WebAssembly plugins, after 0.1.0); this page is the previous
//! client's list and forms, wired to stubs that say so.

use gpui::prelude::*;
use gpui::{AnyElement, Context, Entity, SharedString, Window, div, px};

use super::SettingsView;
use super::kit::{self, Tone, button, card, error_line, fs, hint, row, section, segmented};
use crate::components::{InputEvent, TextInput, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::theme::ActiveTheme as _;

/// The plugins that ship with the previous client.
const BUILT_IN: [(&str, &str); 8] = [
    ("Clock", "Time and date, with a second time zone."),
    ("Weather", "Current weather and a 4-day forecast."),
    ("Focus timer", "Pomodoro and a free countdown."),
    ("Notes", "A quick notepad that saves itself."),
    ("To-do", "A short task list."),
    ("Currency", "Convert between common currencies."),
    ("Dice", "Dice and coin for game nights."),
    ("Calendar", "A month at a glance."),
];

const SOURCES: [&str; 3] = ["From file", "Paste code", "GitHub / Gist"];

pub struct PluginsState {
    name: Entity<TextInput>,
    address: Entity<TextInput>,
    file_name: Entity<TextInput>,
    source: usize,
    pub(super) error: Option<SharedString>,
}

impl PluginsState {
    pub fn new(window: &mut Window, cx: &mut Context<SettingsView>) -> Self {
        let input =
            |placeholder: &'static str, window: &mut Window, cx: &mut Context<SettingsView>| {
                let input = cx.new(|cx| {
                    TextInput::new(window, cx)
                        .placeholder(placeholder)
                        .bare(true)
                        .text_size(13.)
                });
                cx.subscribe(&input, |_, _, event: &InputEvent, cx| {
                    if let InputEvent::Change = event {
                        cx.notify();
                    }
                })
                .detach();
                input
            };
        Self {
            name: input("Weather", window, cx),
            address: input("https://example.com/plugin.html", window, cx),
            file_name: input("Page title or file name", window, cx),
            source: 0,
            error: None,
        }
    }
}

impl SettingsView {
    fn install_plugin_stub(&mut self, cx: &mut Context<Self>) {
        let request = self
            .state
            .read(cx)
            .core()
            .install_plugin(std::path::PathBuf::new());
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| {
                this.plugins.error = result.err().map(|e| format!("{e:#}").into());
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn plugins_page(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let theme = cx.theme().clone();
        let built_in_rows: Vec<AnyElement> = BUILT_IN
            .iter()
            .enumerate()
            .map(|(index, (name, description))| {
                let add = h_flex()
                    .id(("plugin-add", index))
                    .h(px(24.))
                    .px(px(14.))
                    .rounded_full()
                    .bg(theme.primary_container)
                    .text_color(theme.primary_on_container)
                    .text_size(fs(12.))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .cursor_pointer()
                    .hover(|el| el.bg(theme.primary_container.opacity(0.8)))
                    .child("Add")
                    .on_click(cx.listener(|this, _, _, cx| this.install_plugin_stub(cx)));
                row(
                    cx,
                    *name,
                    Some((*description).into()),
                    Some(add.into_any_element()),
                )
            })
            .collect();
        let built_in = section(
            "Built-in Plugins",
            vec![
                card(cx, built_in_rows),
                hint(
                    cx,
                    "Ready to use: no account, no key. They run isolated like every other plugin and show up as small cards in the sidebar.",
                ),
            ],
        );

        let ready = !self.plugins.name.read(cx).value().trim().is_empty()
            && !self.plugins.address.read(cx).value().trim().is_empty();
        let add_button = if ready {
            h_flex()
                .child(button(
                    cx,
                    "add-plugin",
                    "Add Plugin",
                    Tone::Primary,
                    cx.listener(|this, _, _, cx| this.install_plugin_stub(cx)),
                ))
                .into_any_element()
        } else {
            kit::disabled_button(cx, "add-plugin", "Add Plugin", Tone::Primary).into_any_element()
        };
        let labelled = |cx: &gpui::App, label: &'static str, input: &Entity<TextInput>| {
            v_flex()
                .flex_1()
                .gap(px(6.))
                .child(
                    div()
                        .text_size(fs(13.))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .child(label),
                )
                .child(kit::field(cx, input.clone()))
        };
        let add_plugin = section(
            "Add Plugin",
            vec![
                card(
                    cx,
                    vec![
                        v_flex()
                            .w_full()
                            .p(px(16.))
                            .gap(px(12.))
                            .child(
                                h_flex()
                                    .items_start()
                                    .gap(px(16.))
                                    .child(labelled(cx, "Name", &self.plugins.name))
                                    .child(labelled(cx, "Address", &self.plugins.address)),
                            )
                            .child(
                                h_flex()
                                    .justify_between()
                                    .child(
                                        div()
                                            .text_size(fs(13.))
                                            .child("https:// addresses, or http://localhost while you build a plugin."),
                                    )
                                    .child(add_button),
                            )
                            .into_any_element(),
                    ],
                ),
                hint(
                    cx,
                    "A plugin is a web page shown inside Diddy, for example a weather widget. It runs isolated from the app and never sees your account, messages or login. Only add pages you trust.",
                ),
            ],
        );

        let source_handler = Self::index_handler(cx, |this, index, cx| {
            this.plugins.source = index;
            cx.notify();
        });
        let source = segmented(
            cx,
            "plugin-source",
            &SOURCES,
            self.plugins.source,
            source_handler,
        );
        let choose = button(
            cx,
            "plugin-choose-file",
            "Choose file",
            Tone::Secondary,
            cx.listener(|this, _, _, cx| this.install_plugin_stub(cx)),
        );
        let without_hosting = section(
            "Without Hosting",
            vec![
                card(
                    cx,
                    vec![
                        v_flex()
                            .w_full()
                            .p(px(16.))
                            .gap(px(12.))
                            .child(h_flex().child(source))
                            .child(labelled(cx, "Name (optional)", &self.plugins.file_name))
                            .child(
                                v_flex()
                                    .w_full()
                                    .h(px(92.))
                                    .items_center()
                                    .justify_center()
                                    .gap(px(8.))
                                    .rounded(px(10.))
                                    .border_1()
                                    .border_dashed()
                                    .border_color(theme.surface_variant_line)
                                    .child(
                                        div().text_size(fs(13.)).child("Drop an .html file here"),
                                    )
                                    .child(
                                        h_flex()
                                            .gap(px(6.))
                                            .child(icon(Icon::File, px(16.)))
                                            .child(choose),
                                    ),
                            )
                            .child(
                                div().text_size(fs(13.)).child(
                                    "Stored on this device, up to 512 KB. No server needed.",
                                ),
                            )
                            .into_any_element(),
                    ],
                ),
                hint(
                    cx,
                    "No server needed: the HTML is stored on this device and runs in the same sandbox as every other plugin, with no extra permissions. Pick a file, paste code, or import a public GitHub file or Gist once.",
                ),
            ],
        );
        let notice = hint(
            cx,
            format!(
                "Plugins are not implemented yet (#{}).",
                diddy_core::planned::issue::PLUGINS
            ),
        );
        let mut sections = vec![notice, built_in, add_plugin, without_hosting];
        if let Some(error) = self.plugins.error.clone() {
            sections.push(error_line(cx, error));
        }
        sections
    }
}
