use std::path::{Path, PathBuf};

use gpui::prelude::*;
use gpui::{
    AnyElement, App, ClickEvent, Context, ElementId, Entity, FontWeight, PathPromptOptions,
    SharedString, Window, div, px, rgb,
};

use super::SettingsView;
use super::kit::{Tone, button, card, error_line, field_with, fs, row_with, section};
use crate::components::{InputEvent, Spinner, TextInput, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::theme::ActiveTheme as _;

/// Whether the export form may be sent: a password, typed the same twice.
pub fn can_export(password: &str, confirm: &str) -> bool {
    !password.is_empty() && password == confirm
}

pub fn confirm_matches(password: &str, confirm: &str) -> bool {
    confirm.is_empty() || password == confirm
}

/// The label of the picked file: its name, or the whole path without one.
pub fn file_label(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

pub struct LocalBackupState {
    export_open: bool,
    password: Entity<TextInput>,
    confirm: Entity<TextInput>,
    exporting: bool,
    export_error: Option<SharedString>,
    /// The key file picked for import.
    file: Option<PathBuf>,
    import_password: Entity<TextInput>,
    importing: bool,
    import_error: Option<SharedString>,
}

impl LocalBackupState {
    pub fn new(window: &mut Window, cx: &mut Context<SettingsView>) -> Self {
        let input = |window: &mut Window, cx: &mut Context<SettingsView>, export: bool| {
            let input = cx.new(|cx| {
                TextInput::new(window, cx)
                    .masked(true)
                    .bare(true)
                    .text_size(13.)
            });
            cx.subscribe_in(
                &input,
                window,
                move |this, _, event: &InputEvent, window, cx| match event {
                    InputEvent::Change => cx.notify(),
                    InputEvent::PressEnter { .. } if export => this.export_keys(window, cx),
                    InputEvent::PressEnter { .. } => this.import_keys(window, cx),
                    _ => {}
                },
            )
            .detach();
            input
        };
        Self {
            export_open: false,
            password: input(window, cx, true),
            confirm: input(window, cx, true),
            exporting: false,
            export_error: None,
            file: None,
            import_password: input(window, cx, false),
            importing: false,
            import_error: None,
        }
    }

    pub fn reset(&mut self, window: &mut Window, cx: &mut Context<SettingsView>) {
        self.export_open = false;
        self.export_error = None;
        self.file = None;
        self.import_error = None;
        for input in [&self.password, &self.confirm, &self.import_password] {
            input.update(cx, |input, cx| input.set_value("", window, cx));
        }
    }
}

impl SettingsView {
    fn export_keys(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let backup = &self.local_backup;
        let password = backup.password.read(cx).value().to_owned();
        if backup.exporting || !can_export(&password, backup.confirm.read(cx).value()) {
            return;
        }
        self.local_backup.exporting = true;
        self.local_backup.export_error = None;
        let directory = diddy_core::default_download_dir();
        let prompt = cx.prompt_for_new_path(&directory, Some(diddy_core::KEY_EXPORT_FILE_NAME));
        let core = self.state.read(cx).core().clone();
        cx.spawn_in(window, async move |this, cx| {
            let path = match prompt.await {
                Ok(Ok(Some(path))) => path,
                Ok(Err(err)) => {
                    this.update(cx, |this, cx| {
                        this.local_backup.exporting = false;
                        this.local_backup.export_error = Some(
                            diddy_i18n::t!(
                                "Could not open the file dialog: {{error}}",
                                error = format!("{:#}", err)
                            )
                            .into(),
                        );
                        cx.notify();
                    })
                    .ok();
                    return;
                }
                // Cancelled.
                _ => {
                    this.update(cx, |this, cx| {
                        this.local_backup.exporting = false;
                        cx.notify();
                    })
                    .ok();
                    return;
                }
            };
            let result = core.export_room_keys(path, password).await;
            this.update_in(cx, |this, window, cx| {
                let backup = &mut this.local_backup;
                backup.exporting = false;
                match result {
                    Ok(()) => {
                        for input in [&backup.password, &backup.confirm] {
                            input.update(cx, |input, cx| input.set_value("", window, cx));
                        }
                    }
                    Err(err) => backup.export_error = Some(format!("{err:#}").into()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn pick_key_file(&mut self, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(diddy_i18n::t!("Import").into()),
        });
        cx.spawn(async move |this, cx| {
            let result = picked.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(Ok(Some(paths))) => {
                        if let Some(path) = paths.into_iter().next() {
                            this.local_backup.file = Some(path);
                            this.local_backup.import_error = None;
                        }
                    }
                    Ok(Err(err)) => {
                        this.local_backup.import_error = Some(
                            diddy_i18n::t!(
                                "Could not open the file dialog: {{error}}",
                                error = format!("{:#}", err)
                            )
                            .into(),
                        );
                    }
                    _ => {}
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn import_keys(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let backup = &self.local_backup;
        let password = backup.import_password.read(cx).value().to_owned();
        let Some(path) = backup.file.clone() else {
            return;
        };
        if backup.importing || password.is_empty() {
            return;
        }
        self.local_backup.importing = true;
        self.local_backup.import_error = None;
        let request = self.state.read(cx).core().import_room_keys(path, password);
        cx.spawn_in(window, async move |this, cx| {
            let result = request.await;
            this.update_in(cx, |this, window, cx| {
                let backup = &mut this.local_backup;
                backup.importing = false;
                match result {
                    Ok(_) => {
                        backup.file = None;
                        backup
                            .import_password
                            .update(cx, |input, cx| input.set_value("", window, cx));
                    }
                    Err(err) => backup.import_error = Some(format!("{err:#}").into()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    pub(super) fn local_backup_section(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let backup = &self.local_backup;

        // Export.
        let open = backup.export_open;
        let expand = icon_button(
            cx,
            "export-keys-expand",
            if open {
                Icon::ChevronTop
            } else {
                Icon::ChevronBottom
            },
            if open {
                diddy_i18n::t!("Collapse")
            } else {
                diddy_i18n::t!("Expand")
            },
            cx.listener(|this, _, _, cx| {
                this.local_backup.export_open = !this.local_backup.export_open;
                cx.notify();
            }),
        );
        let password = backup.password.read(cx).value().to_owned();
        let confirm = backup.confirm.read(cx).value().to_owned();
        let export_form = open.then(|| {
            let confirm_field = div()
                .when(!confirm_matches(&password, &confirm), |el| {
                    el.text_color(theme.danger)
                })
                .child(password_field(cx, "export-keys-confirm", &backup.confirm));
            let submit = submit_button(
                cx,
                "export-keys",
                diddy_i18n::t!("Export"),
                backup.exporting,
                cx.listener(|this, _, window, cx| this.export_keys(window, cx)),
            );
            form(
                h_flex()
                    .items_end()
                    .gap(px(8.))
                    .child(labelled(
                        diddy_i18n::t!("New Password"),
                        password_field(cx, "export-keys-password", &backup.password),
                    ))
                    .child(labelled(
                        diddy_i18n::t!("Confirm Password"),
                        confirm_field.into_any_element(),
                    ))
                    .child(submit),
                backup.export_error.clone(),
                cx,
            )
        });
        let export_row = row_with(
            cx,
            diddy_i18n::t!("Export Messages Data"),
            Some(
                diddy_i18n::t!("Save password protected copy of encryption data on your device to decrypt messages later.")
                    .into(),
            ),
            Some(expand.into_any_element()),
            export_form.unwrap_or_else(|| div().into_any_element()),
        );

        // Import.
        let import_after = match &backup.file {
            Some(path) => h_flex()
                .id("import-keys-file")
                .flex_none()
                .max_w(px(200.))
                .h(px(32.))
                .px(px(12.))
                .gap(px(6.))
                .rounded(px(6.))
                .bg(theme.warning_container)
                .text_color(theme.warning_on_container)
                .text_size(fs(13.))
                .font_weight(FontWeight::MEDIUM)
                .cursor_pointer()
                .hover(|el| el.opacity(0.9))
                .child(icon(Icon::File, px(16.)).filled(true))
                .child(
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .child(file_label(path)),
                )
                .child(icon(Icon::Cross, px(16.)))
                .on_click(cx.listener(|this, _, _, cx| {
                    let backup = &mut this.local_backup;
                    if backup.importing {
                        return;
                    }
                    backup.file = None;
                    backup.import_error = None;
                    cx.notify();
                }))
                .into_any_element(),
            None => icon_button(
                cx,
                "import-keys",
                Icon::ArrowRight,
                diddy_i18n::t!("Import"),
                cx.listener(|this, _, _, cx| this.pick_key_file(cx)),
            )
            .into_any_element(),
        };
        let import_form = backup.file.as_ref().map(|_| {
            let submit = submit_button(
                cx,
                "import-keys-decrypt",
                diddy_i18n::t!("Decrypt"),
                backup.importing,
                cx.listener(|this, _, window, cx| this.import_keys(window, cx)),
            );
            form(
                h_flex()
                    .items_end()
                    .gap(px(8.))
                    .child(labelled(
                        diddy_i18n::t!("Password"),
                        password_field(cx, "import-keys-password", &backup.import_password),
                    ))
                    .child(submit),
                None,
                cx,
            )
        });
        // An error of the file dialog shows even without a file.
        let import_below = match import_form {
            Some(form) => v_flex()
                .gap(px(4.))
                .child(form)
                .children(backup.import_error.clone().map(|e| error_line(cx, e)))
                .into_any_element(),
            None => match backup.import_error.clone() {
                Some(error) => error_line(cx, error),
                None => div().into_any_element(),
            },
        };
        let import_row = row_with(
            cx,
            diddy_i18n::t!("Import Messages Data"),
            Some(
                diddy_i18n::t!("Load password protected copy of encryption data from device to decrypt your messages.")
                    .into(),
            ),
            Some(import_after),
            import_below,
        );

        section(
            diddy_i18n::t!("Local Backup"),
            vec![card(cx, vec![export_row, import_row])],
        )
    }
}

/// A form below a row: the controls and, under them, the error.
fn form(controls: gpui::Div, error: Option<SharedString>, cx: &App) -> AnyElement {
    v_flex()
        .w_full()
        .gap(px(4.))
        .child(controls)
        .children(error.map(|error| error_line(cx, error)))
        .into_any_element()
}

fn labelled(label: &'static str, field: AnyElement) -> gpui::Div {
    v_flex()
        .flex_1()
        .min_w_0()
        .gap(px(4.))
        .child(
            div()
                .text_size(fs(12.))
                .font_weight(FontWeight::MEDIUM)
                .child(label),
        )
        .child(field)
}

/// A password field with the eye that shows what was typed.
fn password_field(
    cx: &Context<SettingsView>,
    id: &'static str,
    input: &Entity<TextInput>,
) -> AnyElement {
    let theme = cx.theme();
    let masked = input.read(cx).is_masked();
    let eye = h_flex()
        .id(id)
        .flex_none()
        .size(px(26.))
        .justify_center()
        .rounded(px(6.))
        .cursor_pointer()
        .hover(|el| el.bg(theme.ghost_hover))
        .child(icon(
            if masked { Icon::EyeBlind } else { Icon::Eye },
            px(16.),
        ))
        .on_click(cx.listener({
            let input = input.clone();
            move |_, _: &ClickEvent, _, cx| {
                input.update(cx, |input, cx| input.toggle_masked(cx));
                cx.notify();
            }
        }));
    field_with(
        cx,
        input.clone(),
        h_flex()
            .w_full()
            .gap(px(4.))
            .child(div().flex_1().min_w_0().child(input.clone()))
            .child(eye),
    )
}

/// The button that sends a form; a spinner and no clicks while it runs.
fn submit_button(
    cx: &App,
    id: &'static str,
    label: &'static str,
    busy: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    if busy {
        h_flex()
            .h(px(40.))
            .gap(px(6.))
            .child(super::kit::disabled_button(cx, id, label, Tone::Secondary).h(px(40.)))
            .child(Spinner::new().size(px(16.)))
            .into_any_element()
    } else {
        button(cx, id, label, Tone::Secondary, on_click)
            .h(px(40.))
            .into_any_element()
    }
}

/// A secondary 32 px button with an icon before its label, as the previous
/// client's Expand and Import buttons.
fn icon_button(
    cx: &App,
    id: impl Into<ElementId>,
    glyph: Icon,
    label: &'static str,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> gpui::Stateful<gpui::Div> {
    let theme = cx.theme();
    let fg = if theme.dark {
        theme.foreground
    } else {
        rgb(0x0d0d0d).into()
    };
    h_flex()
        .id(id)
        .flex_none()
        .h(px(32.))
        .px(px(12.))
        .gap(px(6.))
        .rounded(px(6.))
        .bg(theme.secondary)
        .text_color(fg)
        .text_size(fs(13.))
        .font_weight(FontWeight::MEDIUM)
        .cursor_pointer()
        .hover(|el| el.bg(theme.secondary_hover))
        .active(|el| el.bg(theme.secondary_active))
        .child(icon(glyph, px(16.)).filled(true))
        .child(label)
        .on_click(move |event, window, cx| {
            cx.stop_propagation();
            on_click(event, window, cx)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn export_needs_the_same_password_twice() {
        assert!(can_export("secret", "secret"));
        assert!(!can_export("secret", "secreT"));
        assert!(!can_export("", ""));
        assert!(!can_export("secret", ""));
    }

    #[test]
    fn an_empty_confirmation_is_not_marked() {
        assert!(confirm_matches("secret", ""));
        assert!(confirm_matches("secret", "secret"));
        assert!(!confirm_matches("secret", "sec"));
    }

    #[test]
    fn the_file_shows_by_its_name() {
        assert_eq!(
            file_label(Path::new("/home/me/Downloads/diddy-keys.txt")),
            "diddy-keys.txt"
        );
        assert_eq!(file_label(Path::new("/")), "/");
    }
}
