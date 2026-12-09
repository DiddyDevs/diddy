//! The "Plugins" section of the settings: what is installed, what each plugin
//! may do, switching them off, removing and installing them.

use std::path::PathBuf;

use diddy_plugins::Permission;
use diddy_plugins::manager::{PluginManager, PluginStatus, PluginSummary};
use diddy_plugins::store::Candidate;
use gpui::prelude::*;
use gpui::{AnyElement, Context, Entity, FontWeight, PathPromptOptions, SharedString, Window, div};

use super::settings::section;
use crate::components::{Button, Toggle, h_flex, v_flex};
use crate::plugins::Plugins;
use crate::theme::{ActiveTheme as _, Theme};

pub struct PluginsSettings {
    plugins: Entity<Plugins>,
    /// Read from disk and waiting for the user to accept its permissions.
    candidate: Option<Candidate>,
    /// Plugin whose removal waits for a second click.
    removing: Option<String>,
    /// An install, removal or switch is in progress.
    busy: bool,
    error: Option<SharedString>,
}

impl PluginsSettings {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let plugins = Plugins::global(cx);
        cx.observe(&plugins, |_, _, cx| cx.notify()).detach();
        Self {
            plugins,
            candidate: None,
            removing: None,
            busy: false,
            error: None,
        }
    }

    /// Runs a change off the UI thread (it may compile a plugin or wait for
    /// one that is busy), then shows the result.
    fn change(
        &mut self,
        change: impl FnOnce(&PluginManager) -> anyhow::Result<()> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        let Some(manager) = self.plugins.read(cx).manager().cloned() else {
            return;
        };
        self.busy = true;
        self.error = None;
        cx.notify();
        let task = cx.background_spawn(async move { change(&manager) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.busy = false;
                this.error = result.err().map(|err| format!("{err:#}").into());
                this.plugins.update(cx, |plugins, cx| plugins.reload(cx));
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Asks for a folder or a `.zip` and reads the plugin in it. Nothing is
    /// installed before the user confirms.
    fn pick(&mut self, folder: bool, cx: &mut Context<Self>) {
        // Not every platform's dialog can offer files and folders at once.
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: !folder,
            directories: folder,
            multiple: false,
            prompt: Some("Select plugin".into()),
        });
        self.error = None;
        cx.spawn(async move |this, cx| {
            let path = match paths.await {
                Ok(Ok(paths)) => paths.and_then(|paths| paths.into_iter().next()),
                Ok(Err(err)) => {
                    this.update(cx, |this, cx| {
                        this.error =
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
                this.update(cx, |this, cx| this.inspect(path, cx)).ok();
            }
        })
        .detach();
    }

    fn inspect(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let Some(manager) = self.plugins.read(cx).manager().cloned() else {
            return;
        };
        let task = cx.background_spawn(async move { manager.inspect(&path) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(candidate) => this.candidate = Some(candidate),
                    Err(err) => this.error = Some(format!("{err:#}").into()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn install(&mut self, cx: &mut Context<Self>) {
        if let Some(candidate) = self.candidate.take() {
            self.change(move |manager| manager.install(&candidate), cx);
        }
    }

    /// What the user agrees to by installing.
    fn render_candidate(
        &self,
        candidate: &Candidate,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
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
        card(theme)
            .border_color(theme.primary)
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title),
            )
            .child(muted(theme, format!("By {}", manifest.author)))
            .when(!manifest.description.is_empty(), |el| {
                el.child(muted(theme, manifest.description.clone()))
            })
            .child(permissions(theme, &manifest.permissions, &added))
            .child(muted(
                theme,
                "Only install plugins from people you trust.".to_owned(),
            ))
            .child(
                h_flex()
                    .justify_end()
                    .gap_2()
                    .child(Button::new("plugin-cancel", "Cancel").on_click(cx.listener(
                        |this, _, _, cx| {
                            this.candidate = None;
                            cx.notify();
                        },
                    )))
                    .child(
                        Button::new("plugin-confirm", confirm)
                            .primary()
                            .disabled(self.busy)
                            .on_click(cx.listener(|this, _, _, cx| this.install(cx))),
                    ),
            )
            .into_any_element()
    }

    fn render_plugin(
        &self,
        plugin: &PluginSummary,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let this = cx.entity();
        let toggle_id = plugin.id.clone();
        let toggle = Toggle::new(element_id("plugin-enabled", &plugin.id), plugin.enabled)
            .on_change(move |enabled, _, cx| {
                let id = toggle_id.clone();
                this.update(cx, |this, cx| {
                    if !this.busy {
                        this.change(move |manager| manager.set_enabled(&id, enabled), cx);
                    }
                });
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
        let removal = if self.removing.as_deref() == Some(plugin.id.as_str()) {
            h_flex()
                .justify_end()
                .gap_2()
                .child(muted(theme, "Remove the plugin and its data?".to_owned()))
                .child(
                    Button::new(element_id("plugin-keep", &plugin.id), "Cancel").on_click(
                        cx.listener(|this, _, _, cx| {
                            this.removing = None;
                            cx.notify();
                        }),
                    ),
                )
                .child(
                    Button::new(element_id("plugin-remove", &plugin.id), "Remove")
                        .primary()
                        .disabled(self.busy)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.removing = None;
                            let id = id.clone();
                            this.change(move |manager| manager.uninstall(&id), cx);
                        })),
                )
        } else {
            h_flex().justify_end().child(
                Button::new(element_id("plugin-uninstall", &plugin.id), "Uninstall…").on_click(
                    cx.listener(move |this, _, _, cx| {
                        this.removing = Some(id.clone());
                        cx.notify();
                    }),
                ),
            )
        };

        card(theme)
            .child(
                h_flex()
                    .justify_between()
                    .gap_4()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(format!("{} {}", plugin.name, plugin.version)),
                    )
                    .child(toggle),
            )
            .child(muted(theme, format!("By {}", plugin.author)))
            .when(!plugin.description.is_empty(), |el| {
                el.child(muted(theme, plugin.description.clone()))
            })
            .child(permissions(theme, &plugin.permissions, &[]))
            .children(plugin.commands.iter().map(|command| {
                let usage = if command.usage.is_empty() {
                    String::new()
                } else {
                    format!(" {}", command.usage)
                };
                muted(
                    theme,
                    format!("/{}{usage} – {}", command.name, command.description),
                )
            }))
            .children(problem.map(|text| div().text_xs().text_color(theme.danger).child(text)))
            .child(removal)
            .into_any_element()
    }
}

impl Render for PluginsSettings {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let plugins = self.plugins.read(cx);
        if plugins.manager().is_none() {
            let unavailable = muted(&theme, "Plugins are unavailable on this system.".to_owned());
            return section(&theme, "Plugins", vec![unavailable.into_any_element()])
                .into_any_element();
        }
        let installed = plugins.summaries().to_vec();

        let mut rows = Vec::new();
        if installed.is_empty() {
            rows.push(
                muted(
                    &theme,
                    "No plugins installed. Plugins add slash commands and react to messages."
                        .to_owned(),
                )
                .into_any_element(),
            );
        }
        for plugin in &installed {
            rows.push(self.render_plugin(plugin, &theme, cx));
        }
        if let Some(candidate) = self.candidate.clone() {
            rows.push(self.render_candidate(&candidate, &theme, cx));
        }
        if let Some(error) = &self.error {
            rows.push(
                div()
                    .text_xs()
                    .text_color(theme.danger)
                    .child(error.clone())
                    .into_any_element(),
            );
        }
        rows.push(
            h_flex()
                .gap_2()
                .child(
                    Button::new("plugin-from-folder", "Install from folder…")
                        .disabled(self.busy)
                        .on_click(cx.listener(|this, _, _, cx| this.pick(true, cx))),
                )
                .child(
                    Button::new("plugin-from-zip", "Install from zip…")
                        .disabled(self.busy)
                        .on_click(cx.listener(|this, _, _, cx| this.pick(false, cx))),
                )
                .into_any_element(),
        );
        section(&theme, "Plugins", rows).into_any_element()
    }
}

/// The permissions in plain words; those in `added` are marked as new.
fn permissions(theme: &Theme, permissions: &[Permission], added: &[Permission]) -> gpui::Div {
    let list = v_flex().gap_0p5();
    if permissions.is_empty() {
        return list.child(muted(theme, "Needs no permissions.".to_owned()));
    }
    list.children(permissions.iter().map(|permission| {
        let new = added.contains(permission);
        div()
            .text_xs()
            .when(new, |el| el.font_weight(FontWeight::SEMIBOLD))
            .child(format!(
                "• {}{}",
                permission.description(),
                if new { " (new)" } else { "" }
            ))
    }))
}

fn card(theme: &Theme) -> gpui::Div {
    v_flex()
        .gap_1p5()
        .p_3()
        .rounded_md()
        .border_1()
        .border_color(theme.border)
}

fn muted(theme: &Theme, text: String) -> gpui::Div {
    div()
        .text_xs()
        .text_color(theme.muted_foreground)
        .child(text)
}

fn element_id(what: &str, plugin_id: &str) -> SharedString {
    format!("{what}-{plugin_id}").into()
}
