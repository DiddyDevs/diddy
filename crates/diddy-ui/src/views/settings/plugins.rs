//! Settings → Plugins: the installed WebAssembly plugins (`diddy-plugins`),
//! what each may do, their settings, switching them off, removing and
//! installing them.

use std::path::PathBuf;

use diddy_plugins::manager::{PluginManager, PluginSetting, PluginStatus, PluginSummary};
use diddy_plugins::store::Candidate;
use diddy_plugins::{Permission, SettingKind, SettingValue};
use gpui::prelude::*;
use gpui::{AnyElement, App, Context, PathPromptOptions, SharedString, Window, div, px};

use super::SettingsView;
use super::kit::{self, Tone, button, card, error_line, fs, hint, row, row_with, section, switch};
use crate::components::{h_flex, v_flex};
use crate::plugin_calls;
use crate::plugin_page_model::embedding_available;
use crate::plugins::Plugins;
use crate::theme::ActiveTheme as _;

#[derive(Default)]
pub struct PluginsState {
    /// Read from disk and waiting for the user to accept its permissions.
    candidate: Option<Candidate>,
    /// Plugin whose removal waits for a second click.
    removing: Option<String>,
    /// An install, removal or switch is in progress.
    busy: bool,
    pub(super) error: Option<SharedString>,
}

impl PluginsState {
    /// Clears what was left over from the last visit.
    pub(super) fn reset(&mut self) {
        self.candidate = None;
        self.removing = None;
        self.error = None;
    }
}

/// Redraws the settings when the plugins change (one crashed, say).
pub(super) fn observe(cx: &mut Context<SettingsView>) {
    if let Some(plugins) = Plugins::try_global(cx) {
        cx.observe(&plugins, |_, _, cx| cx.notify()).detach();
    }
}

fn manager(cx: &App) -> Option<PluginManager> {
    Plugins::try_global(cx).and_then(|plugins| plugins.read(cx).manager().cloned())
}

impl SettingsView {
    /// Runs a change off the UI thread (it may compile a plugin or wait for
    /// one that is busy), then shows the result.
    fn change_plugins(
        &mut self,
        change: impl FnOnce(&PluginManager) -> anyhow::Result<()> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        let Some(manager) = manager(cx) else {
            return;
        };
        self.plugins.busy = true;
        self.plugins.error = None;
        cx.notify();
        let task = cx.background_spawn(async move { change(&manager) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.plugins.busy = false;
                this.plugins.error = result.err().map(|err| format!("{err:#}").into());
                if let Some(plugins) = Plugins::try_global(cx) {
                    plugins.update(cx, |plugins, cx| plugins.reload(cx));
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Asks for a folder or a `.zip` and reads the plugin in it. Nothing is
    /// installed before the user confirms.
    fn pick_plugin(&mut self, folder: bool, cx: &mut Context<Self>) {
        // Not every platform's dialog can offer files and folders at once.
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: !folder,
            directories: folder,
            multiple: false,
            prompt: Some("Select plugin".into()),
        });
        self.plugins.error = None;
        cx.spawn(async move |this, cx| {
            let path = match paths.await {
                Ok(Ok(paths)) => paths.and_then(|paths| paths.into_iter().next()),
                Ok(Err(err)) => {
                    this.update(cx, |this, cx| {
                        this.plugins.error =
                            Some(format!("Could not open the file dialog: {err:#}").into());
                        cx.notify();
                    })
                    .ok();
                    None
                }
                // The dialog went away without an answer.
                Err(_) => None,
            };
            if let Some(path) = path {
                this.update(cx, |this, cx| this.inspect_plugin(path, cx))
                    .ok();
            }
        })
        .detach();
    }

    fn inspect_plugin(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let Some(manager) = manager(cx) else {
            return;
        };
        let task = cx.background_spawn(async move { manager.inspect(&path) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(candidate) => this.plugins.candidate = Some(candidate),
                    Err(err) => this.plugins.error = Some(format!("{err:#}").into()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn install_plugin(&mut self, cx: &mut Context<Self>) {
        if let Some(candidate) = self.plugins.candidate.take() {
            self.change_plugins(move |manager| manager.install(&candidate), cx);
        }
    }

    pub(super) fn plugins_page(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let Some(plugins) = Plugins::try_global(cx) else {
            return vec![hint(cx, "Plugins are unavailable on this system.")];
        };
        if plugins.read(cx).manager().is_none() {
            return vec![hint(cx, "Plugins are unavailable on this system.")];
        }
        let installed = plugins.read(cx).summaries().to_vec();

        let mut sections = Vec::new();
        let installed_section = if installed.is_empty() {
            section(
                "Installed Plugins",
                vec![hint(
                    cx,
                    "No plugins installed. Plugins add slash commands and react to messages.",
                )],
            )
        } else {
            let rows = installed
                .iter()
                .enumerate()
                .map(|(index, plugin)| self.plugin_row(index, plugin, window, cx))
                .collect();
            section("Installed Plugins", vec![card(cx, rows)])
        };
        sections.push(installed_section);

        if let Some(candidate) = self.plugins.candidate.clone() {
            sections.push(self.candidate_section(&candidate, cx));
        }

        let busy = self.plugins.busy;
        let choose = |cx: &mut Context<Self>, id: &'static str, label: &'static str, folder| {
            if busy {
                kit::disabled_button(cx, id, label, Tone::Secondary).into_any_element()
            } else {
                button(
                    cx,
                    id,
                    label,
                    Tone::Secondary,
                    cx.listener(move |this, _, _, cx| this.pick_plugin(folder, cx)),
                )
                .into_any_element()
            }
        };
        let from_folder = choose(cx, "plugin-from-folder", "Choose folder", true);
        let from_zip = choose(cx, "plugin-from-zip", "Choose file", false);
        sections.push(section(
            "Add Plugin",
            vec![
                card(
                    cx,
                    vec![
                        row(
                            cx,
                            "From a folder",
                            Some("A folder with plugin.json and the plugin's .wasm file.".into()),
                            Some(from_folder),
                        ),
                        row(
                            cx,
                            "From a zip file",
                            Some("The same, packed as a .zip.".into()),
                            Some(from_zip),
                        ),
                    ],
                ),
                hint(
                    cx,
                    "A plugin is a WebAssembly component. It runs isolated from the app and can only do what you allow when you install it. Only install plugins from people you trust.",
                ),
            ],
        ));
        if let Some(error) = self.plugins.error.clone() {
            sections.push(error_line(cx, error));
        }
        sections
    }

    fn plugin_row(
        &self,
        index: usize,
        plugin: &PluginSummary,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let settings: Vec<AnyElement> = plugin
            .settings
            .iter()
            .filter(|setting| !setting.spec.hidden)
            .map(|setting| setting_row(&plugin.id, setting, window, cx))
            .collect();
        let theme = cx.theme().clone();
        let this = cx.entity();
        let id = plugin.id.clone();
        let toggle = switch(cx, ("plugin-enabled", index), plugin.enabled, {
            move |enabled, _, cx| {
                let id = id.clone();
                this.update(cx, |this, cx| {
                    if !this.plugins.busy {
                        this.change_plugins(move |manager| manager.set_enabled(&id, enabled), cx);
                    }
                });
            }
        });

        let problem = match &plugin.status {
            PluginStatus::Crashed { reason, disabled } => Some(if *disabled {
                format!("Switched off after repeated failures: {reason}")
            } else {
                format!("Last run failed: {reason}")
            }),
            PluginStatus::Enabled | PluginStatus::Disabled => None,
        };

        let id = plugin.id.clone();
        let removal = if plugin.built_in {
            // Ships with Diddy: it can be switched off, not removed.
            h_flex()
        } else if self.plugins.removing.as_deref() == Some(plugin.id.as_str()) {
            let remove = if self.plugins.busy {
                kit::disabled_button(cx, ("plugin-remove", index), "Remove", Tone::Critical)
            } else {
                button(
                    cx,
                    ("plugin-remove", index),
                    "Remove",
                    Tone::Critical,
                    cx.listener(move |this, _, _, cx| {
                        this.plugins.removing = None;
                        let id = id.clone();
                        this.change_plugins(move |manager| manager.uninstall(&id), cx);
                    }),
                )
            };
            h_flex()
                .gap(px(8.))
                .child(
                    div()
                        .flex_1()
                        .text_size(fs(12.))
                        .child(diddy_i18n::t!("Remove the plugin and its data?")),
                )
                .child(button(
                    cx,
                    ("plugin-keep", index),
                    "Cancel",
                    Tone::Secondary,
                    cx.listener(|this, _, _, cx| {
                        this.plugins.removing = None;
                        cx.notify();
                    }),
                ))
                .child(remove)
        } else {
            h_flex().child(button(
                cx,
                ("plugin-uninstall", index),
                "Uninstall",
                Tone::Quiet,
                cx.listener(move |this, _, _, cx| {
                    this.plugins.removing = Some(id.clone());
                    cx.notify();
                }),
            ))
        };

        let by = if plugin.built_in {
            "Ships with Diddy".to_owned()
        } else {
            format!("By {}", plugin.author)
        };
        let description = if plugin.description.is_empty() {
            by
        } else {
            format!("{by} · {}", plugin.description)
        };
        let below = v_flex()
            .gap(px(8.))
            .child(permission_list(
                cx,
                &plugin.permissions,
                &[],
                Sites {
                    hosts: &plugin.hosts,
                    frame_hosts: &plugin.frame_hosts,
                    page_in_browser: !embedding_available(),
                },
            ))
            .children(plugin.commands.iter().map(|command| {
                let usage = if command.usage.is_empty() {
                    String::new()
                } else {
                    format!(" {}", command.usage)
                };
                small(
                    cx,
                    format!("/{}{usage} – {}", command.name, command.description),
                )
            }))
            .children(settings)
            .children(problem.map(|text| {
                div()
                    .text_size(fs(12.))
                    .text_color(theme.danger)
                    .child(text)
            }))
            .child(removal)
            .into_any_element();
        row_with(
            cx,
            format!("{} {}", plugin.name, plugin.version),
            Some(description.into()),
            Some(toggle),
            below,
        )
    }

    /// What the user agrees to by installing.
    fn candidate_section(&self, candidate: &Candidate, cx: &mut Context<Self>) -> AnyElement {
        let manifest = &candidate.manifest;
        let (title, confirm) = match &candidate.replaces {
            Some(old) => (
                format!(
                    "Update {} from {} to {}?",
                    manifest.name, old.version, manifest.version
                ),
                "Update",
            ),
            None => (
                format!("Install {} {}?", manifest.name, manifest.version),
                "Install",
            ),
        };
        let added = candidate.added_permissions();
        let description = if manifest.description.is_empty() {
            format!("By {}", manifest.author)
        } else {
            format!("By {} · {}", manifest.author, manifest.description)
        };
        let confirm_button = if self.plugins.busy {
            kit::disabled_button(cx, "plugin-confirm", confirm, Tone::Primary)
        } else {
            button(
                cx,
                "plugin-confirm",
                confirm,
                Tone::Primary,
                cx.listener(|this, _, _, cx| this.install_plugin(cx)),
            )
        };
        let buttons = h_flex()
            .justify_end()
            .gap(px(8.))
            .child(button(
                cx,
                "plugin-cancel",
                "Cancel",
                Tone::Secondary,
                cx.listener(|this, _, _, cx| {
                    this.plugins.candidate = None;
                    cx.notify();
                }),
            ))
            .child(confirm_button);
        let below = v_flex()
            .gap(px(12.))
            .child(permission_list(
                cx,
                &manifest.permissions,
                &added,
                Sites {
                    hosts: &manifest.hosts,
                    frame_hosts: &manifest.frame_hosts,
                    page_in_browser: !embedding_available(),
                },
            ))
            .child(buttons)
            .into_any_element();
        section(
            title,
            vec![card(
                cx,
                vec![row_with(
                    cx,
                    manifest.name.clone(),
                    Some(description.into()),
                    None,
                    below,
                )],
            )],
        )
    }
}

/// One of a plugin's settings: its label and description, and the switch,
/// select or stepper that changes it.
fn setting_row(
    plugin_id: &str,
    setting: &PluginSetting,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let spec = &setting.spec;
    let id = SharedString::from(format!("plugin-setting-{plugin_id}-{}", spec.id));
    let change = {
        let (plugin_id, key) = (plugin_id.to_owned(), spec.id.clone());
        move |value: SettingValue, cx: &mut App| {
            plugin_calls::set_setting(plugin_id.clone(), key.clone(), value, cx).detach();
        }
    };
    let control = match (&spec.kind, &setting.value) {
        (SettingKind::Toggle { .. }, SettingValue::Toggle(on)) => {
            switch(cx, id, *on, move |on, _, cx| {
                change(SettingValue::Toggle(on), cx)
            })
        }
        (SettingKind::Choice { options, .. }, SettingValue::Choice(current)) => {
            let labels: Vec<SharedString> = options
                .iter()
                .map(|option| option.label.clone().into())
                .collect();
            let values: Vec<String> = options.iter().map(|option| option.value.clone()).collect();
            let selected = values.iter().position(|v| v == current).unwrap_or(0);
            kit::select(cx, window, id, &labels, selected, move |index, _, cx| {
                if let Some(value) = values.get(index) {
                    change(SettingValue::Choice(value.clone()), cx);
                }
            })
        }
        (SettingKind::Range { min, max, step, .. }, SettingValue::Number(number)) => {
            let (min, max, step, number) = (*min, *max, *step, *number);
            let change = std::rc::Rc::new(change);
            let down = change.clone();
            h_flex()
                .gap(px(8.))
                .child(kit::pill(
                    cx,
                    (id.clone(), 0),
                    "−",
                    Tone::Secondary,
                    move |_, _, cx| {
                        down(SettingValue::Number(stepped(number, -step, min, max)), cx)
                    },
                ))
                .child(
                    div()
                        .min_w(px(32.))
                        .text_size(fs(13.))
                        .text_center()
                        .child(number.to_string()),
                )
                .child(kit::pill(
                    cx,
                    (id, 1),
                    "+",
                    Tone::Secondary,
                    move |_, _, cx| {
                        change(SettingValue::Number(stepped(number, step, min, max)), cx)
                    },
                ))
                .into_any_element()
        }
        // A value of another kind than declared cannot come from the host.
        _ => div().into_any_element(),
    };
    h_flex()
        .gap(px(20.))
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap(px(2.))
                .child(div().text_size(fs(13.)).child(spec.label.clone()))
                .when(!spec.description.is_empty(), |el| {
                    el.child(small(cx, spec.description.clone()))
                }),
        )
        .child(div().flex_none().child(control))
        .into_any_element()
}

/// One step up (`delta` > 0) or down from `value`, within `min..=max`.
pub fn stepped(value: i64, delta: i64, min: i64, max: i64) -> i64 {
    value.saturating_add(delta).clamp(min, max)
}

/// The sites a plugin names in its manifest.
#[derive(Clone, Copy, Default)]
pub struct Sites<'a> {
    /// What it fetches from (`network`).
    pub hosts: &'a [String],
    /// What its page embeds (`page`).
    pub frame_hosts: &'a [String],
    /// The page opens in the browser (no webview on this platform), where Diddy cannot keep it
    /// on these sites (#760).
    pub page_in_browser: bool,
}

/// The lines of the permission list: plain words, those in `added` marked as
/// new, for `network` the hosts the plugin connects to and for `page` the
/// sites its page shows content from.
pub fn permission_lines(
    permissions: &[Permission],
    added: &[Permission],
    sites: Sites<'_>,
) -> Vec<String> {
    if permissions.is_empty() {
        return vec!["Needs no permissions.".to_owned()];
    }
    permissions
        .iter()
        .map(|permission| {
            let new = if added.contains(permission) {
                " (new)"
            } else {
                ""
            };
            let hosts = match permission {
                Permission::Network if !sites.hosts.is_empty() => {
                    format!(": {}", sites.hosts.join(", "))
                }
                Permission::Page => {
                    let mut text = String::new();
                    if !sites.frame_hosts.is_empty() {
                        text = format!(", with content from {}", sites.frame_hosts.join(", "));
                    }
                    if sites.page_in_browser {
                        text.push_str(
                            " (it opens in your browser, where it could also go to other sites)",
                        );
                    }
                    text
                }
                _ => String::new(),
            };
            format!("• {}{hosts}{new}", permission.description())
        })
        .collect()
}

fn permission_list(
    cx: &App,
    permissions: &[Permission],
    added: &[Permission],
    sites: Sites<'_>,
) -> gpui::Div {
    v_flex().gap(px(2.)).children(
        permission_lines(permissions, added, sites)
            .into_iter()
            .map(|line| small(cx, line)),
    )
}

fn small(cx: &App, text: String) -> gpui::Div {
    div()
        .text_size(fs(12.))
        .line_height(fs(16.))
        .text_color(kit::description_color(cx.theme()))
        .child(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_range_steps_within_its_bounds() {
        assert_eq!(stepped(50, 10, 0, 100), 60);
        assert_eq!(stepped(95, 10, 0, 100), 100);
        assert_eq!(stepped(5, -10, 0, 100), 0);
        assert_eq!(stepped(i64::MAX, 1, 0, 100), 100);
    }

    #[test]
    fn permissions_are_listed_in_plain_words_with_new_ones_marked() {
        let none = Sites::default();
        assert_eq!(permission_lines(&[], &[], none), ["Needs no permissions."]);
        assert_eq!(
            permission_lines(
                &[Permission::Commands, Permission::SendMessages],
                &[Permission::SendMessages],
                none
            ),
            [
                "• Add slash commands to the message box",
                "• Send messages as you (new)",
            ]
        );
        let hosts = ["sponsor.ajay.app".to_owned()];
        let frames = ["www.youtube-nocookie.com".to_owned()];
        let sites = Sites {
            hosts: &hosts,
            frame_hosts: &frames,
            page_in_browser: false,
        };
        assert_eq!(
            permission_lines(&[Permission::Network, Permission::Page], &[], sites),
            [
                "• Connect to the web sites it names: sponsor.ajay.app",
                "• Add its own button, panel and web page to your calls, with content from \
                 www.youtube-nocookie.com",
            ]
        );
        assert_eq!(
            permission_lines(&[Permission::Page], &[], none),
            ["• Add its own button, panel and web page to your calls"]
        );
        let browser = Sites {
            page_in_browser: true,
            ..sites
        };
        assert_eq!(
            permission_lines(&[Permission::Page], &[], browser),
            [
                "• Add its own button, panel and web page to your calls, with content from \
              www.youtube-nocookie.com (it opens in your browser, where it could also go to \
              other sites)"
            ]
        );
    }
}
