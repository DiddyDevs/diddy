use std::path::{Path, PathBuf};

use gpui::prelude::*;
use gpui::{
    AnyElement, App, ClickEvent, Context, Entity, Focusable, FontWeight, PathPromptOptions,
    SharedString, Window, div, px,
};

use super::SettingsView;
use super::cells::{self, Cell, Cells, End};
use super::kit::{self, Tone, button, card, error_line, field_with, fs, row_with, section};
use crate::components::{
    Button, IconButton, IconButtonSize, InputEvent, TextInput, h_flex, icon, v_flex,
};
use crate::icons::Icon;
use crate::phone_theme::faint;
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

/// What an import brought, which the messages themselves show only later or
/// not at all.
fn imported_text(new_keys: u64) -> String {
    match new_keys {
        0 => diddy_i18n::t!("There were no new keys in the file.").to_owned(),
        count => diddy_i18n::tn!(
            "{{count}} new key was added.",
            "{{count}} new keys were added.",
            count
        ),
    }
}

pub struct LocalBackupState {
    export_open: bool,
    password: Entity<TextInput>,
    confirm: Entity<TextInput>,
    exporting: bool,
    export_error: Option<SharedString>,
    /// What the last export did, until the next one.
    exported: Option<SharedString>,
    /// The key file picked for import.
    file: Option<PathBuf>,
    import_password: Entity<TextInput>,
    importing: bool,
    import_error: Option<SharedString>,
    /// What the last import brought, until the next one.
    imported: Option<SharedString>,
}

impl LocalBackupState {
    pub(super) fn is_busy(&self) -> bool {
        self.exporting || self.importing
    }

    pub fn new(window: &mut Window, cx: &mut Context<SettingsView>) -> Self {
        // On a phone the fields have no labels beside them.
        let phone = crate::state::on_phone(cx);
        let input = |window: &mut Window,
                     cx: &mut Context<SettingsView>,
                     label: &'static str,
                     export: bool| {
            let input = cx.new(|cx| {
                TextInput::new(window, cx)
                    .masked(true)
                    .bare(true)
                    .text_size(kit::field_size(cx))
                    .placeholder(if phone { label } else { "" })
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
            password: input(window, cx, diddy_i18n::t!("New Password"), true),
            confirm: input(window, cx, diddy_i18n::t!("Confirm Password"), true),
            exporting: false,
            export_error: None,
            exported: None,
            file: None,
            import_password: input(window, cx, diddy_i18n::t!("Password"), false),
            importing: false,
            import_error: None,
            imported: None,
        }
    }

    pub fn reset(&mut self, window: &mut Window, cx: &mut Context<SettingsView>) {
        self.export_open = false;
        self.export_error = None;
        self.exported = None;
        self.file = None;
        self.import_error = None;
        self.imported = None;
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
        self.local_backup.exported = None;
        let prompt = crate::choose_place(cx, diddy_core::KEY_EXPORT_FILE_NAME);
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
            let name = file_label(&path);
            let result = core.export_room_keys(path, password).await;
            this.update_in(cx, |this, window, cx| {
                let backup = &mut this.local_backup;
                backup.exporting = false;
                match result {
                    Ok(()) => {
                        backup.exported =
                            Some(diddy_i18n::t!("Saved as {{file}}.", file = name).into());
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

    fn pick_key_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picked = crate::choose_files(
            cx,
            PathPromptOptions {
                files: true,
                directories: false,
                multiple: false,
                prompt: Some(diddy_i18n::t!("Import").into()),
            },
        );
        cx.spawn_in(window, async move |this, cx| {
            let result = picked.await;
            this.update_in(cx, |this, window, cx| {
                match result {
                    Ok(Ok(Some(paths))) => {
                        if let Some(path) = paths.into_iter().next() {
                            this.local_backup.file = Some(path);
                            this.local_backup.import_error = None;
                            this.local_backup.imported = None;
                            let password = &this.local_backup.import_password;
                            password.focus_handle(cx).focus(window, cx);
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
                    Ok(new_keys) => {
                        backup.imported = Some(imported_text(new_keys).into());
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
        let backup = &self.local_backup;

        // Export.
        let open = backup.export_open;
        let expand = Button::new(
            "export-keys-expand",
            if open {
                diddy_i18n::t!("Collapse")
            } else {
                diddy_i18n::t!("Expand")
            },
        )
        .secondary()
        .after(icon(
            if open {
                Icon::ChevronTop
            } else {
                Icon::ChevronBottom
            },
            px(16.),
        ))
        .on_click(cx.listener(|this, _, window, cx| {
            let backup = &mut this.local_backup;
            backup.export_open = !backup.export_open;
            if backup.export_open {
                backup.password.focus_handle(cx).focus(window, cx);
            }
            cx.notify();
        }));
        let password = backup.password.read(cx).value().to_owned();
        let confirm = backup.confirm.read(cx).value().to_owned();
        let export_form = open.then(|| {
            let confirm_field = v_flex()
                .gap(px(4.))
                .child(password_field(cx, "export-keys-confirm", &backup.confirm))
                .when(!confirm_matches(&password, &confirm), |el| {
                    el.child(error_line(
                        cx,
                        diddy_i18n::t!("The passwords do not match."),
                    ))
                });
            let submit = submit_button(
                cx,
                "export-keys",
                diddy_i18n::t!("Export"),
                backup.exporting,
                cx.listener(|this, _, window, cx| this.export_keys(window, cx)),
            );
            form(
                h_flex()
                    .flex_wrap()
                    .items_start()
                    .gap(px(8.))
                    .child(labelled(
                        diddy_i18n::t!("New Password"),
                        password_field(cx, "export-keys-password", &backup.password),
                    ))
                    .child(labelled(
                        diddy_i18n::t!("Confirm Password"),
                        confirm_field.into_any_element(),
                    ))
                    .child(under_label(submit)),
                backup.export_error.clone(),
                cx,
            )
            .children(backup.exported.clone().map(|text| done_line(cx, text)))
            .into_any_element()
        });
        let export_row = row_with(
            cx,
            diddy_i18n::t!("Export Message Keys"),
            Some(diddy_i18n::t!("Save your encryption keys to a password-protected file, so you can read old messages later.").into()),
            Some(expand.into_any_element()),
            export_form.unwrap_or_else(|| div().into_any_element()),
        );

        // Import.
        let import_after = match &backup.file {
            Some(path) => Button::new("import-keys-file", short_file_label(path))
                .secondary()
                .before(icon(Icon::File, px(16.)))
                .after(icon(Icon::Cross, px(16.)))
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
            None => Button::new("import-keys", diddy_i18n::t!("Import"))
                .secondary()
                .after(icon(Icon::ArrowRight, px(16.)))
                .on_click(cx.listener(|this, _, window, cx| this.pick_key_file(window, cx)))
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
                    .flex_wrap()
                    .items_start()
                    .gap(px(8.))
                    .child(labelled(
                        diddy_i18n::t!("Password"),
                        password_field(cx, "import-keys-password", &backup.import_password),
                    ))
                    .child(under_label(submit)),
                None,
                cx,
            )
            .into_any_element()
        });
        // An error of the file dialog shows even without a file.
        let import_below = match import_form {
            Some(form) => v_flex()
                .gap(px(4.))
                .child(form)
                .children(backup.import_error.clone().map(|e| error_line(cx, e)))
                .into_any_element(),
            None => match (backup.import_error.clone(), backup.imported.clone()) {
                (Some(error), _) => error_line(cx, error),
                (None, Some(text)) => done_line(cx, text),
                (None, None) => div().into_any_element(),
            },
        };
        let import_row = row_with(
            cx,
            diddy_i18n::t!("Import Message Keys"),
            Some(
                diddy_i18n::t!(
                    "Load encryption keys from a password-protected file to decrypt your messages."
                )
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

/// The copy of the keys in a file, on a phone.
impl SettingsView {
    pub(super) fn key_file_cells(&self, cx: &mut Context<Self>) -> Vec<Cells> {
        let theme = cx.theme().clone();
        let backup = &self.local_backup;
        let password = backup.password.read(cx).value().to_owned();
        let confirm = backup.confirm.read(cx).value().to_owned();
        let act = |id: &'static str, label: &'static str, busy: bool, ready: bool| {
            let cell = Cell::new(id, label);
            if busy {
                (cell.color(theme.muted_foreground).end(End::Busy), false)
            } else if ready {
                (cell.color(theme.primary), true)
            } else {
                (cell.color(faint(&theme)), false)
            }
        };
        let field = |id: &'static str, input: &Entity<TextInput>| {
            cells::field(id, None, input.clone(), End::Nothing, &theme)
        };
        let new = field("export-keys-password", &backup.password);
        let again = field("export-keys-confirm", &backup.confirm);
        let old = field("import-keys-password", &backup.import_password);
        let (export, ready) = act(
            "export-keys",
            diddy_i18n::t!("Export…"),
            backup.exporting,
            can_export(&password, &confirm),
        );
        let export = if ready {
            export.on_press(cx.listener(|this, _, window, cx| this.export_keys(window, cx)))
        } else {
            export
        };
        let mismatch = (!confirm_matches(&password, &confirm))
            .then(|| diddy_i18n::t!("The passwords do not match.").into());
        let export = Cells::titled(diddy_i18n::t!("Export Message Keys"))
            .cells([new, again, export])
            .note(
                backup
                    .exported
                    .clone()
                    .unwrap_or_else(|| diddy_i18n::t!("Save your encryption keys to a password-protected file, so you can read old messages later.").into()),
            )
            .error(backup.export_error.clone().or(mismatch));
        let file = Cell::new("import-keys-file", diddy_i18n::t!("Choose File…"))
            .color(theme.primary)
            .value(backup.file.as_deref().map(|path| file_label(path).into()))
            .on_press(cx.listener(|this, _, window, cx| {
                if !this.local_backup.importing {
                    this.pick_key_file(window, cx)
                }
            }));
        let mut import = Cells::titled(diddy_i18n::t!("Import Message Keys")).cell(file);
        if backup.file.is_some() {
            let typed = !backup.import_password.read(cx).value().is_empty();
            let (decrypt, ready) = act(
                "import-keys-decrypt",
                diddy_i18n::t!("Decrypt"),
                backup.importing,
                typed,
            );
            import = import.cell(old).cell(if ready {
                decrypt.on_press(cx.listener(|this, _, window, cx| this.import_keys(window, cx)))
            } else {
                decrypt
            });
        }
        let import = import
            .note(backup.imported.clone().unwrap_or_else(|| {
                diddy_i18n::t!(
                    "Load encryption keys from a password-protected file to decrypt your messages."
                )
                .into()
            }))
            .error(backup.import_error.clone());
        vec![export, import]
    }
}

/// A form below a row: the controls and, under them, the error.
fn form(controls: gpui::Div, error: Option<SharedString>, cx: &App) -> gpui::Div {
    v_flex()
        .w_full()
        .gap(px(4.))
        .child(controls)
        .children(error.map(|error| error_line(cx, error)))
}

/// Under a row when what it does has worked.
fn done_line(cx: &App, text: SharedString) -> AnyElement {
    let color = cx.theme().success;
    h_flex()
        .gap(px(6.))
        .text_size(fs(12.))
        .line_height(fs(16.))
        .text_color(color)
        .child(icon(Icon::Check, px(14.)).color(color))
        .child(text)
        .into_any_element()
}

fn labelled(label: &'static str, field: AnyElement) -> gpui::Div {
    v_flex()
        .flex_1()
        .min_w(fs(160.))
        .gap(px(4.))
        .child(
            div()
                .text_size(fs(12.))
                .line_height(fs(16.))
                .font_weight(FontWeight::MEDIUM)
                .child(label),
        )
        .child(field)
}

/// Puts a button on the line of the fields beside the labelled ones.
fn under_label(button: AnyElement) -> gpui::Div {
    div().pt(fs(20.)).child(button)
}

/// A password field with the eye that shows what was typed.
fn password_field(
    cx: &Context<SettingsView>,
    id: &'static str,
    input: &Entity<TextInput>,
) -> AnyElement {
    let masked = input.read(cx).is_masked();
    let eye = IconButton::new(
        id,
        if masked { Icon::EyeBlind } else { Icon::Eye },
        if masked {
            diddy_i18n::t!("Show password")
        } else {
            diddy_i18n::t!("Hide password")
        },
    )
    .size(IconButtonSize::Small)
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
    button(cx, id, label, Tone::Primary, on_click)
        .loading(busy)
        .into_any_element()
}

/// The picked file's name, cut in the middle of a long one so that the end
/// stays visible.
fn short_file_label(path: &Path) -> String {
    const MOST: usize = 28;
    let name = file_label(path);
    let letters: Vec<char> = name.chars().collect();
    if letters.len() <= MOST {
        return name;
    }
    let start: String = letters[..MOST / 2].iter().collect();
    let end: String = letters[letters.len() - MOST / 2 + 1..].iter().collect();
    format!("{start}…{end}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_file_name_keeps_its_end() {
        assert_eq!(short_file_label(Path::new("/tmp/keys.txt")), "keys.txt");
        let long = short_file_label(Path::new("/tmp/element-keys-of-a-very-long-name-2026.txt"));
        assert_eq!(long.chars().count(), 28);
        assert!(long.starts_with("element-keys-o") && long.ends_with("-2026.txt"));
    }

    #[test]
    fn an_import_says_what_it_brought() {
        assert_eq!(imported_text(0), "There were no new keys in the file.");
        assert_eq!(imported_text(1), "1 new key was added.");
        assert_eq!(imported_text(12), "12 new keys were added.");
    }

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
