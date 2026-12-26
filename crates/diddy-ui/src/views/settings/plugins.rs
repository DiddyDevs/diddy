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
use super::cells::{self, Cell, Cells, End};
use super::kit::{self, Tone, button, card, error_line, fs, hint, row, row_with, section, switch};
use super::layout::Screen;
use super::phone::Ask;
use super::rows::switch_cell;
use crate::components::{IconButton, h_flex, v_flex};
use crate::native::{Haptic, haptic};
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
    /// The plugin whose switch or removal the error is about; `None` for one
    /// about adding a plugin.
    failed: Option<String>,
}

impl PluginsState {
    pub(super) fn is_busy(&self) -> bool {
        self.busy
    }

    /// Clears what was left over from the last visit.
    pub(super) fn reset(&mut self) {
        self.candidate = None;
        self.removing = None;
        self.error = None;
        self.failed = None;
    }
}

/// Redraws the settings when the plugins change (one crashed, say).
pub(super) fn observe(cx: &mut Context<SettingsView>) {
    if let Some(plugins) = Plugins::try_global(cx) {
        cx.observe(&plugins, |_, _, cx| cx.notify()).detach();
    }
}

fn manager(cx: &App) -> Option<PluginManager> {
    Plugins::try_global(cx).map(|plugins| plugins.read(cx).manager().clone())
}

impl SettingsView {
    /// Runs a change off the UI thread (it may compile a plugin or wait for
    /// one that is busy), then shows the result.
    fn change_plugins(
        &mut self,
        plugin: Option<String>,
        change: impl FnOnce(&PluginManager) -> anyhow::Result<()> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        let Some(manager) = manager(cx) else {
            return;
        };
        self.plugins.busy = true;
        self.plugins.error = None;
        self.plugins.failed = plugin;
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
            prompt: Some(diddy_i18n::t!("Select plugin").into()),
        });
        self.plugins.error = None;
        self.plugins.failed = None;
        cx.spawn(async move |this, cx| {
            let path = match paths.await {
                Ok(Ok(paths)) => paths.and_then(|paths| paths.into_iter().next()),
                Ok(Err(err)) => {
                    this.update(cx, |this, cx| {
                        this.plugins.error = Some(
                            diddy_i18n::t!(
                                "Could not open the file dialog: {{error}}",
                                error = format!("{:#}", err)
                            )
                            .into(),
                        );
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

    #[cfg(target_family = "wasm")]
    fn review_catalog(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.plugins.busy {
            return;
        }
        if let Some(manager) = manager(cx) {
            self.plugins.error = None;
            self.plugins.failed = None;
            match manager.catalog_entry(id) {
                Ok(candidate) => self.plugins.candidate = Some(candidate),
                Err(err) => self.plugins.error = Some(err.to_string().into()),
            }
            cx.notify();
        }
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
            self.change_plugins(None, move |manager| manager.install(&candidate), cx);
        }
    }

    pub(super) fn plugins_page(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let Some(plugins) = Plugins::try_global(cx) else {
            return vec![hint(
                cx,
                diddy_i18n::t!("Plugins are unavailable on this system."),
            )];
        };
        let installed = plugins.read(cx).summaries().to_vec();
        let problem = plugins.read(cx).state_problem().map(|reason| {
            diddy_i18n::t!(
                "Diddy cannot tell which plugins were on, so those you installed are off. They can be switched on again once this is solved: {{reason}}",
                reason = reason
            )
        });

        let mut sections = Vec::new();
        sections.extend(problem.map(|problem| error_line(cx, problem)));
        let installed_section = if installed.is_empty() {
            section(
                diddy_i18n::t!("Installed Plugins"),
                vec![hint(
                    cx,
                    diddy_i18n::t!(
                        "No plugins installed. Plugins add slash commands and react to messages."
                    ),
                )],
            )
        } else {
            let rows = installed
                .iter()
                .enumerate()
                .map(|(index, plugin)| self.plugin_row(index, plugin, window, cx))
                .collect();
            section(diddy_i18n::t!("Installed Plugins"), vec![card(cx, rows)])
        };
        sections.push(installed_section);

        if let Some(candidate) = self.plugins.candidate.clone() {
            sections.push(self.candidate_section(&candidate, cx));
        }

        #[cfg(target_family = "wasm")]
        {
            let mut choices = Vec::new();
            for manifest in diddy_plugins::store::catalog() {
                let id = manifest.id;
                choices.push(
                    button(
                        cx,
                        SharedString::from(format!("catalog-{id}")),
                        manifest.name,
                        Tone::Secondary,
                        cx.listener(move |this, _, _, cx| this.review_catalog(&id, cx)),
                    )
                    .into_any_element(),
                );
            }
            choices.push(hint(cx, diddy_i18n::t!("The operator of this site prepares the plugins listed here. Review their permissions before installing one.")));
            sections.push(section(diddy_i18n::t!("Add Plugin"), choices));
        }
        if !cfg!(target_family = "wasm") {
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
            let from_folder = choose(
                cx,
                "plugin-from-folder",
                diddy_i18n::t!("Choose folder"),
                true,
            );
            let from_zip = choose(cx, "plugin-from-zip", diddy_i18n::t!("Choose file"), false);
            sections.push(section(
            diddy_i18n::t!("Add Plugin"),
            vec![
                card(
                    cx,
                    vec![
                        row(
                            cx,
                            diddy_i18n::t!("From a folder"),
                            Some(diddy_i18n::t!("A folder with plugin.json and the plugin's .wasm file.").into()),
                            Some(from_folder),
                        ),
                        row(
                            cx,
                            diddy_i18n::t!("From a zip file"),
                            Some(diddy_i18n::t!("The same, packed as a .zip.").into()),
                            Some(from_zip),
                        ),
                    ],
                ),
                hint(
                    cx,
                    diddy_i18n::t!("A plugin is a WebAssembly component. It runs isolated from the app and can only do what you allow when you install it. Only install plugins from people you trust."),
                ),
            ],
        ));
        }
        if let Some(error) = self.plugins.error.clone()
            && self.plugins.failed.is_none()
        {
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
        let broken = matches!(plugin.status, PluginStatus::Broken { .. });
        let toggle = switch(cx, ("plugin-enabled", index), plugin.enabled, {
            move |enabled, _, cx| {
                let id = id.clone();
                this.update(cx, |this, cx| {
                    if !this.plugins.busy {
                        this.change_plugins(
                            Some(id.clone()),
                            move |manager| manager.set_enabled(&id, enabled),
                            cx,
                        );
                    }
                });
            }
        });

        let problem = problem_text(&plugin.status);

        let id = plugin.id.clone();
        let removal = if plugin.built_in {
            // Ships with Diddy: it can be switched off, not removed.
            h_flex()
        } else if self.plugins.removing.as_deref() == Some(plugin.id.as_str()) {
            let remove = if self.plugins.busy {
                kit::disabled_button(
                    cx,
                    ("plugin-remove", index),
                    diddy_i18n::t!("Remove"),
                    Tone::Critical,
                )
            } else {
                button(
                    cx,
                    ("plugin-remove", index),
                    diddy_i18n::t!("Remove"),
                    Tone::Critical,
                    cx.listener(move |this, _, _, cx| {
                        this.plugins.removing = None;
                        let id = id.clone();
                        this.change_plugins(
                            Some(id.clone()),
                            move |manager| manager.uninstall(&id),
                            cx,
                        );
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
                    diddy_i18n::t!("Cancel"),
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
                diddy_i18n::t!("Uninstall"),
                Tone::CriticalSoft,
                cx.listener(move |this, _, _, cx| {
                    this.plugins.removing = Some(id.clone());
                    cx.notify();
                }),
            ))
        };

        let description = row_description(plugin.built_in, &plugin.author, &plugin.description);
        let below = v_flex()
            .gap(px(8.))
            .children(plugin.needs_consent.then(|| {
                div().text_size(fs(12.)).text_color(theme.warning).child(diddy_i18n::t!(
                    "Diddy does not know what you allowed this plugin. Switching it on allows it this:"
                ))
            }))
            // What a broken one may do is unknown, which is not "no permissions".
            .children((!broken).then(|| {
                permission_list(
                    cx,
                    &plugin.permissions,
                    &[],
                    Sites {
                        hosts: &plugin.hosts,
                        frame_hosts: &plugin.frame_hosts,
                        page_in_browser: !embedding_available(),
                    },
                )
            }))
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
            .children(
                self.plugins
                    .error
                    .clone()
                    .filter(|_| self.plugins.failed.as_deref() == Some(plugin.id.as_str()))
                    .map(|error| error_line(cx, error)),
            )
            .into_any_element();
        row_with(
            cx,
            row_title(&plugin.name, &plugin.version),
            description.map(Into::into),
            // Nothing to switch on: it can only be removed or updated.
            (!broken).then_some(toggle),
            below,
        )
    }

    /// What the user agrees to by installing.
    fn candidate_section(&self, candidate: &Candidate, cx: &mut Context<Self>) -> AnyElement {
        let manifest = &candidate.manifest;
        let title = candidate_title(
            &manifest.name,
            candidate.replaces.as_ref().map(|old| old.version.as_str()),
            &manifest.version,
        );
        let confirm = match &candidate.replaces {
            Some(_) => diddy_i18n::t!("Update"),
            None => diddy_i18n::t!("Install"),
        };
        let added = candidate.added_permissions();
        let description = if manifest.description.is_empty() {
            diddy_i18n::t!("By {{author}}", author = manifest.author)
        } else {
            diddy_i18n::t!(
                "By {{author}} · {{description}}",
                author = manifest.author,
                description = manifest.description
            )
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
                diddy_i18n::t!("Cancel"),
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

/// Why a plugin does not run, if it does not.
fn problem_text(status: &PluginStatus) -> Option<String> {
    match status {
        PluginStatus::Crashed { reason, disabled } => Some(if *disabled {
            diddy_i18n::t!(
                "Switched off after repeated failures: {{reason}}",
                reason = reason
            )
        } else {
            diddy_i18n::t!("Last run failed: {{reason}}", reason = reason)
        }),
        PluginStatus::Broken { reason } => Some(diddy_i18n::t!(
            "This plugin cannot run: {{reason}}",
            reason = reason
        )),
        PluginStatus::Enabled | PluginStatus::Disabled => None,
    }
}

/// The plugins on a phone: a list, and a page for each.
impl SettingsView {
    fn installed_plugins(cx: &App) -> Option<Vec<PluginSummary>> {
        Plugins::try_global(cx).map(|plugins| plugins.read(cx).summaries().to_vec())
    }

    pub(super) fn plugin_name(&self, id: &str, cx: &App) -> Option<String> {
        let plugins = Self::installed_plugins(cx)?;
        let plugin = plugins.into_iter().find(|plugin| plugin.id == id)?;
        Some(plugin.name)
    }

    pub(super) fn plugins_cells(&self, cx: &mut Context<Self>) -> Vec<Cells> {
        let theme = cx.theme().clone();
        let Some(installed) = Self::installed_plugins(cx) else {
            return vec![
                Cells::new().note(diddy_i18n::t!("Plugins are unavailable on this system.")),
            ];
        };
        let rows: Vec<_> = installed
            .into_iter()
            .map(|plugin| {
                let id = plugin.id.clone();
                let value = if problem_text(&plugin.status).is_some() {
                    diddy_i18n::t!("Problem")
                } else if plugin.enabled {
                    diddy_i18n::t!("On")
                } else {
                    diddy_i18n::t!("Off")
                };
                Cell::new(SharedString::from(format!("plugin-{id}")), plugin.name)
                    .value(Some(value.into()))
                    .end(End::Chevron)
                    .on_press(cx.listener(move |this, _, window, cx| {
                        this.push(Screen::Plugin(id.clone()), window, cx)
                    }))
            })
            .collect();
        let list = if rows.is_empty() {
            Cells::new().note(diddy_i18n::t!(
                "No plugins installed. Plugins add slash commands and react to messages."
            ))
        } else {
            Cells::titled(diddy_i18n::t!("Installed Plugins")).cells(rows)
        };
        let pick = |cx: &mut Context<Self>, id: &'static str, label: &'static str, folder: bool| {
            let cell = Cell::new(id, label);
            if self.plugins.busy {
                cell.color(theme.muted_foreground)
            } else {
                cell.color(theme.primary)
                    .on_press(cx.listener(move |this, _, _, cx| this.pick_plugin(folder, cx)))
            }
        };
        let add = Cells::titled(diddy_i18n::t!("Add Plugin"))
            .cell(pick(
                cx,
                "plugin-from-folder",
                diddy_i18n::t!("From a folder"),
                true,
            ))
            .cell(pick(
                cx,
                "plugin-from-zip",
                diddy_i18n::t!("From a zip file"),
                false,
            ))
            .note(diddy_i18n::t!("A plugin is a WebAssembly component. It runs isolated from the app and can only do what you allow when you install it. Only install plugins from people you trust."))
            .error(
                self.plugins
                    .error
                    .clone()
                    .filter(|_| self.plugins.failed.is_none()),
            );
        #[cfg(target_family = "wasm")]
        let add = {
            let _ = add;
            let mut choices = Cells::titled(diddy_i18n::t!("Add Plugin"));
            for manifest in diddy_plugins::store::catalog() {
                let id = manifest.id;
                choices = choices.cell(
                    Cell::new(SharedString::from(format!("catalog-{id}")), manifest.name)
                        .on_press(cx.listener(move |this, _, _, cx| this.review_catalog(&id, cx))),
                );
            }
            choices
                .note(diddy_i18n::t!("The operator of this site prepares the plugins listed here. Review their permissions before installing one."))
                .error(self.plugins.error.clone())
        };
        vec![list, add]
    }

    /// What the user agrees to by installing the plugin just read from a file.
    pub(super) fn candidate_cells(&self, cx: &mut Context<Self>) -> Option<Cells> {
        let candidate = self.plugins.candidate.as_ref()?;
        let manifest = &candidate.manifest;
        let added = candidate.added_permissions();
        let lines = permission_lines(
            &manifest.permissions,
            &added,
            Sites {
                hosts: &manifest.hosts,
                frame_hosts: &manifest.frame_hosts,
                page_in_browser: !embedding_available(),
            },
        );
        let old = candidate.replaces.as_ref();
        let title = candidate_title(
            &manifest.name,
            old.map(|old| old.version.as_str()),
            &manifest.version,
        );
        let label = match old {
            Some(_) => diddy_i18n::t!("Update"),
            None => diddy_i18n::t!("Install"),
        };
        let theme = cx.theme();
        let install = Cell::new("plugin-confirm", label).color(theme.primary);
        let install = if self.plugins.busy {
            install.end(End::Busy)
        } else {
            install.on_press(cx.listener(|this, _, _, cx| this.install_plugin(cx)))
        };
        let cells = Cells::titled(title)
            .cell(Cell::new("plugin-candidate", manifest.name.clone()).detail(
                row_description(false, &manifest.author, &manifest.description).map(Into::into),
            ))
            .cell(install)
            .cell(
                Cell::new("plugin-cancel", diddy_i18n::t!("Cancel")).on_press(cx.listener(
                    |this, _, _, cx| {
                        this.plugins.candidate = None;
                        cx.notify();
                    },
                )),
            );
        Some(lines.into_iter().fold(cells, Cells::note))
    }

    /// A plugin: its switch, its settings, what it may do, and removing it.
    pub(super) fn plugin_cells(
        &self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<Cells> {
        let theme = cx.theme().clone();
        let installed = Self::installed_plugins(cx).unwrap_or_default();
        let Some(plugin) = installed.into_iter().find(|plugin| plugin.id == id) else {
            return vec![Cells::new().note(diddy_i18n::t!("This plugin is not installed."))];
        };
        let broken = matches!(plugin.status, PluginStatus::Broken { .. });
        let failed = self.plugins.error.clone();
        let failed = failed.filter(|_| self.plugins.failed.as_deref() == Some(id));
        let mut first = Cells::new().error(problem_text(&plugin.status).map(Into::into));
        if !broken {
            let (view, id) = (cx.weak_entity(), plugin.id.clone());
            first = first.cell(switch_cell(
                "plugin-enabled",
                diddy_i18n::t!("Use this plugin"),
                plugin.enabled,
                self.plugins.busy,
                move |enabled, _, cx| {
                    let id = id.clone();
                    view.update(cx, |this, cx| {
                        this.change_plugins(
                            Some(id.clone()),
                            move |manager| manager.set_enabled(&id, enabled),
                            cx,
                        )
                    })
                    .ok();
                },
            ));
        }
        let about = row_description(plugin.built_in, &plugin.author, &plugin.description);
        let first = match about {
            Some(about) => first.note(about),
            None => first,
        };
        let mut groups = vec![first];
        for setting in plugin.settings.iter().filter(|s| !s.spec.hidden) {
            groups.push(plugin_setting_cells(&plugin.id, setting, window, cx));
        }
        if !plugin.commands.is_empty() {
            let commands = plugin.commands.iter().enumerate().map(|(index, command)| {
                Cell::new(("plugin-command", index), format!("/{}", command.name))
                    .detail(Some(command.description.clone().into()))
            });
            groups.push(Cells::titled(diddy_i18n::t!("Commands")).cells(commands));
        }
        if !broken {
            let sites = Sites {
                hosts: &plugin.hosts,
                frame_hosts: &plugin.frame_hosts,
                page_in_browser: !embedding_available(),
            };
            let lines = permission_lines(&plugin.permissions, &[], sites);
            groups.push(
                lines
                    .into_iter()
                    .fold(Cells::titled(diddy_i18n::t!("It may")), Cells::note),
            );
        }
        if !plugin.built_in {
            let (id, name) = (plugin.id.clone(), plugin.name.clone());
            let remove = Cell::new("plugin-uninstall", diddy_i18n::t!("Uninstall"));
            let remove = if self.plugins.busy {
                remove.color(theme.muted_foreground).end(End::Busy)
            } else {
                remove
                    .color(theme.danger)
                    .on_press(cx.listener(move |this, _, _, cx| {
                        let id = id.clone();
                        this.ask(
                            Ask::new(diddy_i18n::t!("Uninstall"), move |this, window, cx| {
                                let id = id.clone();
                                this.change_plugins(
                                    Some(id.clone()),
                                    move |manager| manager.uninstall(&id),
                                    cx,
                                );
                                this.go_back(window, cx);
                            })
                            .title(name.clone())
                            .text(diddy_i18n::t!("Remove the plugin and its data?")),
                            cx,
                        )
                    }))
            };
            groups.push(Cells::new().cell(remove));
        }
        if let Some(last) = groups.pop() {
            groups.push(last.error(failed));
        }
        groups
    }
}

/// One of a plugin's settings on a card of its own, with what it does under it.
fn plugin_setting_cells(
    plugin_id: &str,
    setting: &PluginSetting,
    window: &mut Window,
    cx: &mut App,
) -> Cells {
    let spec = &setting.spec;
    let id = SharedString::from(format!("plugin-setting-{plugin_id}-{}", spec.id));
    let (plugin_id, key) = (plugin_id.to_owned(), spec.id.clone());
    let change = move |value: SettingValue, cx: &mut App| {
        plugin_calls::set_setting(plugin_id.clone(), key.clone(), value, cx).detach();
    };
    let cells =
        match (&spec.kind, &setting.value) {
            (SettingKind::Toggle { .. }, SettingValue::Toggle(on)) => Cells::new().cell(
                switch_cell(id, spec.label.clone(), *on, false, move |on, _, cx| {
                    change(SettingValue::Toggle(on), cx)
                }),
            ),
            (SettingKind::Choice { options, .. }, SettingValue::Choice(current)) => {
                let change = std::rc::Rc::new(change);
                let options = options.iter().enumerate().map(|(index, option)| {
                    let (change, value) = (change.clone(), option.value.clone());
                    Cell::new((id.clone(), index), option.label.clone())
                        .end(End::Check(option.value == *current))
                        .on_press(move |_, _, cx| {
                            haptic(Haptic::Selection, cx);
                            change(SettingValue::Choice(value.clone()), cx)
                        })
                });
                Cells::titled(spec.label.clone()).cells(options.collect::<Vec<_>>())
            }
            (SettingKind::Range { min, max, step, .. }, SettingValue::Number(number)) => {
                let slider = cells::slider(
                    cx,
                    window,
                    id.clone(),
                    *number as f32,
                    (*min as f32, *max as f32, *step as f32),
                    None,
                    Some(div().child(number.to_string()).into_any_element()),
                    None,
                    move |value, _, cx| change(SettingValue::Number(value.round() as i64), cx),
                );
                Cells::titled(spec.label.clone()).cell(Cell::own(id, slider))
            }
            // A value of another kind than declared cannot come from the host.
            _ => Cells::new(),
        };
    if spec.description.is_empty() {
        cells
    } else {
        cells.note(spec.description.clone())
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
                .gap(px(4.))
                .child(
                    IconButton::new(
                        (id.clone(), 0),
                        crate::icons::Icon::Minus,
                        diddy_i18n::t!("Less"),
                    )
                    .disabled(number <= min)
                    .on_click(move |_, _, cx| {
                        down(SettingValue::Number(stepped(number, -step, min, max)), cx)
                    }),
                )
                .child(
                    div()
                        .min_w(fs(32.))
                        .text_size(fs(13.))
                        .text_center()
                        .child(number.to_string()),
                )
                .child(
                    IconButton::new((id, 1), crate::icons::Icon::Plus, diddy_i18n::t!("More"))
                        .disabled(number >= max)
                        .on_click(move |_, _, cx| {
                            change(SettingValue::Number(stepped(number, step, min, max)), cx)
                        }),
                )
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

/// The title of a plugin's row. A broken one may not say its version.
fn row_title(name: &str, version: &str) -> String {
    format!("{name} {version}").trim_end().to_owned()
}

/// Who a plugin is by and what it does, under its title. A broken one may say neither.
fn row_description(built_in: bool, author: &str, description: &str) -> Option<String> {
    let by = if built_in {
        diddy_i18n::t!("Ships with Diddy").to_owned()
    } else if author.is_empty() {
        return (!description.is_empty()).then(|| description.to_owned());
    } else {
        diddy_i18n::t!("By {{author}}", author = author)
    };
    Some(if description.is_empty() {
        by
    } else {
        diddy_i18n::t!(
            "{{by}} · {{description}}",
            by = by,
            description = description
        )
    })
}

/// What the confirmation of an install asks. The installed version of a broken plugin may be
/// unknown (empty), which leaves nothing to update "from".
fn candidate_title(name: &str, old: Option<&str>, new: &str) -> String {
    match old.filter(|old| !old.is_empty()) {
        Some(old) => diddy_i18n::t!(
            "Update {{name}} from {{old}} to {{new}}?",
            name = name,
            old = old,
            new = new
        ),
        None => diddy_i18n::t!("Install {{name}} {{version}}?", name = name, version = new),
    }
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
fn permission_description(permission: Permission) -> &'static str {
    match permission {
        Permission::ReadMessages => diddy_i18n::t!("Read the messages of rooms you open"),
        Permission::Commands => diddy_i18n::t!("Add slash commands to the message box"),
        Permission::SendMessages => diddy_i18n::t!("Send messages as you"),
        Permission::Notifications => diddy_i18n::t!("Show notifications"),
        Permission::Storage => diddy_i18n::t!("Store its own data on this device"),
        Permission::UserId => diddy_i18n::t!("See your Matrix ID"),
        Permission::Call => {
            diddy_i18n::t!("See who is in your calls and send messages to their devices")
        }
        Permission::Network => diddy_i18n::t!("Connect to the web sites it names"),
        Permission::Page => diddy_i18n::t!("Add its own button, panel and web page to your calls"),
    }
}

pub fn permission_lines(
    permissions: &[Permission],
    added: &[Permission],
    sites: Sites<'_>,
) -> Vec<String> {
    if permissions.is_empty() {
        return vec![diddy_i18n::t!("Needs no permissions.").to_owned()];
    }
    permissions
        .iter()
        .map(|permission| {
            let description = permission_description(*permission);
            let new = if added.contains(permission) {
                diddy_i18n::t!(" (new)")
            } else {
                ""
            };
            match permission {
                Permission::Network if !sites.hosts.is_empty() => diddy_i18n::t!(
                    "• {{description}}: {{hosts}}{{new}}",
                    description = description,
                    hosts = sites.hosts.join(", "),
                    new = new
                ),
                Permission::Page => {
                    let frames = sites.frame_hosts.join(", ");
                    let browser = diddy_i18n::t!(
                        " (it opens in your browser, where it could also go to other sites)"
                    );
                    if sites.frame_hosts.is_empty() && !sites.page_in_browser {
                        diddy_i18n::t!(
                            "• {{description}}{{new}}",
                            description = description,
                            new = new
                        )
                    } else if sites.frame_hosts.is_empty() {
                        diddy_i18n::t!(
                            "• {{description}}{{browser}}{{new}}",
                            description = description,
                            browser = browser,
                            new = new
                        )
                    } else if sites.page_in_browser {
                        diddy_i18n::t!(
                            "• {{description}}, with content from {{frames}}{{browser}}{{new}}",
                            description = description,
                            frames = frames,
                            browser = browser,
                            new = new
                        )
                    } else {
                        diddy_i18n::t!(
                            "• {{description}}, with content from {{frames}}{{new}}",
                            description = description,
                            frames = frames,
                            new = new
                        )
                    }
                }
                _ => diddy_i18n::t!(
                    "• {{description}}{{new}}",
                    description = description,
                    new = new
                ),
            }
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
    fn what_a_broken_plugin_does_not_say_is_left_out() {
        assert_eq!(row_title("Hello", "1.0.0"), "Hello 1.0.0");
        assert_eq!(row_title("hello", ""), "hello");

        let row = |author, description| row_description(false, author, description);
        assert_eq!(row("Ada", "Waves").as_deref(), Some("By Ada · Waves"));
        assert_eq!(row("Ada", "").as_deref(), Some("By Ada"));
        assert_eq!(row("", "Waves").as_deref(), Some("Waves"));
        assert_eq!(row("", ""), None);
        assert_eq!(
            row_description(true, "Ada", "").as_deref(),
            Some("Ships with Diddy")
        );

        assert_eq!(
            candidate_title("Hello", Some("1.0.0"), "1.1.0"),
            "Update Hello from 1.0.0 to 1.1.0?"
        );
        for old in [None, Some("")] {
            assert_eq!(
                candidate_title("Hello", old, "1.1.0"),
                "Install Hello 1.1.0?"
            );
        }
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
