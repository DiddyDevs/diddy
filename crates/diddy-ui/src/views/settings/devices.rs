//! Settings → Devices: verifying this device, the account's devices and the
//! encryption keys (recovery, backup, local backup).

use diddy_core::{
    BackupStatus, DeviceAccountAction, DeviceInfo, DeviceVerification, EncryptionStatus,
    RecoveryStatus, is_password_required,
};
use gpui::prelude::*;
use gpui::{
    AnyElement, Context, Entity, Focusable as _, FontWeight, SharedString, Window, div, px,
};

use super::SettingsView;
use super::cells::{self, Cell, Cells, End};
use super::kit::{self, Tone, button, card, disabled_button, error_line, field, fs, row, section};
use super::layout::Screen;
use super::phone::Ask;
use crate::components::{IconButton, InputEvent, TextInput, h_flex, v_flex};
use crate::icons::Icon;
use crate::native::FieldKind;
use crate::state::AppState;
use crate::theme::ActiveTheme as _;
use crate::timeline_model::{local_clock_label, local_day_label};

#[derive(Default)]
pub struct DevicesState {
    /// `None` while loading.
    devices: Option<Result<Vec<DeviceInfo>, SharedString>>,
    /// Counts the requests for the list: only the answer to the last one counts.
    asked: usize,
    /// The device whose details are open.
    expanded: Option<String>,
    error: Option<SharedString>,
    /// The device being renamed and its name field.
    rename: Option<(String, Entity<TextInput>)>,
    rename_busy: bool,
    rename_error: Option<SharedString>,
    /// Other devices marked to be logged out, in the order they were picked.
    selected: Vec<String>,
    /// Shown once the server asks for the account password.
    password: Option<Entity<TextInput>>,
    deletion: Deletion,
    delete_error: Option<SharedString>,
    /// The issuer's device list for OAuth sessions, which log devices out
    /// there ("Device Dashboard").
    dashboard: Option<String>,
    refreshing: bool,
    inviting: bool,
    security_error: Option<SharedString>,
}

#[derive(Clone, Debug, Default)]
struct Deletion {
    generation: usize,
    busy: bool,
}

#[derive(Clone, Debug)]
struct Attempt {
    generation: usize,
    targets: Vec<String>,
}

#[derive(Debug, PartialEq, Eq)]
enum Completion<E> {
    Ignore,
    ReloadList,
    UpdateForm(E),
    Refresh { dismiss: bool },
}

impl Deletion {
    fn cancel(&mut self) {
        self.generation += 1;
        self.busy = false;
    }

    fn begin(&mut self, selected: &[String]) -> Attempt {
        self.generation += 1;
        self.busy = true;
        Attempt {
            generation: self.generation,
            targets: selected.to_vec(),
        }
    }

    fn finish<E>(
        &mut self,
        attempt: &Attempt,
        selected: &[String],
        device: Option<&str>,
        result: Result<(), E>,
    ) -> Completion<E> {
        let on_target = device.is_none_or(|id| attempt.targets.iter().any(|target| target == id));
        if !self.busy
            || attempt.generation != self.generation
            || attempt.targets != selected
            || !on_target
        {
            return if result.is_ok() {
                Completion::ReloadList
            } else {
                Completion::Ignore
            };
        }
        self.busy = false;
        match result {
            Ok(()) => Completion::Refresh {
                dismiss: device.is_some(),
            },
            Err(err) => Completion::UpdateForm(err),
        }
    }
}

impl DevicesState {
    pub(super) fn is_busy(&self) -> bool {
        self.rename_busy
    }

    pub fn refresh(&mut self, state: &Entity<AppState>, cx: &mut Context<SettingsView>) {
        self.devices = None;
        self.expanded = None;
        self.error = None;
        self.rename = None;
        self.rename_busy = false;
        self.rename_error = None;
        self.cancel_sign_out();
        self.load(state, false, cx);
    }

    /// Asks for the list again, because it is shown or has changed. What is on
    /// the page stays there meanwhile.
    pub fn reload(&mut self, state: &Entity<AppState>, cx: &mut Context<SettingsView>) {
        // Without a list the first one is on its way.
        if self.devices.is_some() {
            self.load(state, false, cx);
        }
    }

    fn load(
        &mut self,
        state: &Entity<AppState>,
        preserve_form: bool,
        cx: &mut Context<SettingsView>,
    ) {
        self.asked += 1;
        let asked = self.asked;
        let core = state.read(cx).core();
        let request = core.devices();
        let dashboard = core.device_account_url(DeviceAccountAction::List, None);
        cx.spawn(async move |this, cx| {
            let result = request.await;
            let dashboard = dashboard.await.ok().flatten();
            this.update(cx, |this, cx| {
                let page = &mut this.devices_page;
                if page.asked != asked {
                    return;
                }
                page.arrived(result.map_err(|e| format!("{e:#}").into()), preserve_form);
                page.dashboard = dashboard;
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// The answer to the last request. One that failed leaves the list as it was.
    fn arrived(&mut self, answer: Result<Vec<DeviceInfo>, SharedString>, preserve_form: bool) {
        if answer.is_err() && matches!(self.devices, Some(Ok(_))) {
            return;
        }
        // The server refuses to log out a device that is gone.
        if let Ok(devices) = &answer
            && !preserve_form
            && !self.deletion.busy
            && !self.selected.is_empty()
        {
            self.selected
                .retain(|id| devices.iter().any(|device| &device.device_id == id));
            if self.selected.is_empty() {
                self.cancel_sign_out();
            }
        }
        self.devices = Some(answer);
    }

    fn cancel_sign_out(&mut self) {
        self.selected.clear();
        self.password = None;
        self.deletion.cancel();
        self.delete_error = None;
    }
}

/// The line of the log out bar: what is selected, or why it failed.
fn sign_out_summary(selected: usize, error: Option<&str>) -> String {
    match error {
        Some(error) => diddy_i18n::t!(
            "Failed to log out devices! Please try again. {{error}}",
            error = error
        ),
        None => diddy_i18n::t!(
            "Log out selected devices. ({{selected}} selected)",
            selected = selected
        ),
    }
}

fn last_activity(device: &DeviceInfo) -> String {
    match device.last_seen_ts {
        Some(ts) => format!("{} {}", local_day_label(ts), local_clock_label(ts)),
        None => diddy_i18n::t!("Unknown").to_owned(),
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum SecurityAction {
    Verify,
    Continue,
    SetUp,
    Unlock,
    Enable,
    Manage,
}

impl SecurityAction {
    fn label(self) -> &'static str {
        match self {
            Self::Verify => diddy_i18n::t!("Verify this session"),
            Self::Continue => diddy_i18n::t!("Continue"),
            Self::SetUp => diddy_i18n::t!("Set up"),
            Self::Unlock => diddy_i18n::t!("Unlock"),
            Self::Enable => diddy_i18n::t!("Enable"),
            Self::Manage => diddy_i18n::t!("Manage"),
        }
    }
}

type SecurityRow = (&'static str, &'static str, Option<SecurityAction>);

fn security_rows(status: EncryptionStatus) -> [SecurityRow; 4] {
    use SecurityAction::*;
    let verification = match status.device {
        DeviceVerification::Verified => (diddy_i18n::t!("This device is verified."), None),
        DeviceVerification::Unverified => (
            diddy_i18n::t!("Verify this session to restore access to your encrypted messages."),
            Some(Verify),
        ),
        DeviceVerification::Unknown => (diddy_i18n::t!("Checking…"), None),
    };
    let signing = if status.cross_signing.is_complete() {
        (diddy_i18n::t!("Set up on this device."), None)
    } else if status.has_identity {
        (
            diddy_i18n::t!("This device still needs the signing keys."),
            Some(Continue),
        )
    } else if status.can_set_up_recovery() {
        (
            diddy_i18n::t!("Set up cross-signing and recovery together."),
            Some(SetUp),
        )
    } else {
        (diddy_i18n::t!("Checking…"), None)
    };
    let backup = match status.backup {
        BackupStatus::Enabled => diddy_i18n::t!("Server backup: On"),
        BackupStatus::Downloading => diddy_i18n::t!("Server backup: Downloading keys…"),
        BackupStatus::Busy => diddy_i18n::t!("Server backup: Working…"),
        BackupStatus::Inactive => diddy_i18n::t!("Server backup: Inactive"),
    };
    let recovery = match status.recovery {
        RecoveryStatus::Enabled => (
            diddy_i18n::t!("Recovery is enabled on this device."),
            Some(Manage),
        ),
        RecoveryStatus::Incomplete => (
            diddy_i18n::t!("Enter your recovery key or passphrase."),
            Some(Unlock),
        ),
        RecoveryStatus::Disabled if status.can_set_up_recovery() => (
            diddy_i18n::t!("Back up your keys to recover encrypted messages."),
            Some(Enable),
        ),
        RecoveryStatus::Disabled => (
            diddy_i18n::t!("Verify this session before enabling recovery."),
            None,
        ),
        RecoveryStatus::Unknown => (diddy_i18n::t!("Checking…"), None),
    };
    [
        (
            diddy_i18n::t!("Device verification"),
            verification.0,
            verification.1,
        ),
        (diddy_i18n::t!("Cross-signing"), signing.0, signing.1),
        (diddy_i18n::t!("Key backup"), backup, None),
        (diddy_i18n::t!("Recovery"), recovery.0, recovery.1),
    ]
}

impl SettingsView {
    fn refresh_security(&mut self, cx: &mut Context<Self>) {
        if self.devices_page.refreshing {
            return;
        }
        self.devices_page.refreshing = true;
        self.devices_page.security_error = None;
        let refresh = self.state.read(cx).core().refresh_verification_devices();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = refresh.await;
            this.update(cx, |this, cx| {
                this.devices_page.refreshing = false;
                this.devices_page.security_error =
                    result.err().map(|err| format!("{err:#}").into());
                this.devices_page.refresh(&this.state, cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn invite_device(&mut self, id: String, cx: &mut Context<Self>) {
        if self.devices_page.inviting {
            return;
        }
        self.devices_page.inviting = true;
        self.devices_page.error = None;
        let request = self.state.read(cx).core().request_device_verification(id);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| {
                this.devices_page.inviting = false;
                this.devices_page.error = result.err().map(|err| format!("{err:#}").into());
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn run_security(&self, action: SecurityAction, window: &mut Window, cx: &mut Context<Self>) {
        self.security.update(cx, |security, cx| match action {
            SecurityAction::Verify | SecurityAction::Continue => security.open_verify(window, cx),
            SecurityAction::SetUp | SecurityAction::Enable => {
                security.start_inline_recovery(true, window, cx)
            }
            SecurityAction::Unlock => security.start_inline_recovery(false, window, cx),
            SecurityAction::Manage => security.open_panel(window, cx),
        });
    }

    fn device_security(&self, cx: &mut Context<Self>) -> AnyElement {
        let status = self.state.read(cx).encryption;
        let inline = self
            .security
            .update(cx, |security, cx| security.inline_recovery(cx));
        let refresh = if self.devices_page.refreshing {
            disabled_button(
                "security-refresh",
                diddy_i18n::t!("Refreshing…"),
                Tone::Secondary,
            )
        } else {
            button(
                "security-refresh",
                diddy_i18n::t!("Refresh"),
                Tone::Secondary,
                cx.listener(|this, _, _, cx| this.refresh_security(cx)),
            )
        };
        let mut rows = vec![row(
            cx,
            diddy_i18n::t!("Encryption & Recovery"),
            None,
            Some(refresh.into_any_element()),
        )];
        for (i, (name, description, action)) in security_rows(status).into_iter().enumerate() {
            let after = action.filter(|_| inline.is_none()).map(|action| {
                button(
                    ("security-action", i),
                    action.label(),
                    if action == SecurityAction::Verify {
                        Tone::Primary
                    } else {
                        Tone::Secondary
                    },
                    cx.listener(move |this, _, window, cx| this.run_security(action, window, cx)),
                )
                .into_any_element()
            });
            rows.push(row(cx, name, Some(description.into()), after));
        }
        rows.extend(inline);
        let mut cards = vec![card(cx, rows)];
        if let Some(error) = &self.devices_page.security_error {
            cards.push(error_line(cx, error.clone()));
        }
        section(diddy_i18n::t!("Security"), cards)
    }

    fn start_device_rename(
        &mut self,
        device: &DeviceInfo,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = device.display_name.clone().unwrap_or_default();
        let input = cx.new(|cx| {
            TextInput::new(window, cx)
                .kind(FieldKind::Name)
                .placeholder(device.device_id.clone())
                .default_value(name)
                .bare(true)
                .text_size(kit::field_size(cx))
        });
        cx.subscribe_in(
            &input,
            window,
            |this, _, event: &InputEvent, _, cx| match event {
                InputEvent::PressEnter { .. } => this.save_device_rename(cx),
                InputEvent::Change => cx.notify(),
                _ => {}
            },
        )
        .detach();
        window.focus(&input.focus_handle(cx), cx);
        let page = &mut self.devices_page;
        page.rename = Some((device.device_id.clone(), input));
        page.rename_busy = false;
        page.rename_error = None;
        cx.notify();
    }

    fn save_device_rename(&mut self, cx: &mut Context<Self>) {
        let page = &mut self.devices_page;
        if page.rename_busy {
            return;
        }
        let Some((id, input)) = page.rename.as_ref() else {
            return;
        };
        let name = input.read(cx).value().trim().to_owned();
        let unchanged = page
            .devices
            .as_ref()
            .and_then(|devices| devices.as_ref().ok())
            .and_then(|devices| devices.iter().find(|d| &d.device_id == id))
            .is_some_and(|device| device.display_name.as_deref() == Some(name.as_str()));
        if name.is_empty() || unchanged {
            return;
        }
        page.rename_busy = true;
        page.rename_error = None;
        let request = self.state.read(cx).core().rename_device(id.clone(), name);
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(()) => this.devices_page.refresh(&this.state, cx),
                    Err(err) => {
                        this.devices_page.rename_busy = false;
                        this.devices_page.rename_error = Some(format!("{err:#}").into());
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn toggle_device_sign_out(&mut self, id: &str, cx: &mut Context<Self>) {
        let page = &mut self.devices_page;
        if page.deletion.busy {
            return;
        }
        match page.selected.iter().position(|known| known == id) {
            Some(index) => {
                page.selected.remove(index);
            }
            None => page.selected.push(id.to_owned()),
        }
        if page.selected.is_empty() {
            page.cancel_sign_out();
        }
        page.delete_error = None;
        cx.notify();
    }

    /// OAuth sessions log a device out on the issuer's account page.
    fn device_sign_out_in_browser(&mut self, id: String, cx: &mut Context<Self>) {
        let url = self
            .state
            .read(cx)
            .core()
            .device_account_url(DeviceAccountAction::SignOut, Some(id));
        cx.spawn(async move |this, cx| {
            let url = url.await;
            this.update(cx, |this, cx| match url {
                Ok(Some(url)) => cx.open_url(&url),
                Ok(None) => {}
                Err(err) => {
                    this.devices_page.error = Some(format!("{err:#}").into());
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn sign_out_selected_devices(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let page = &mut self.devices_page;
        if page.deletion.busy || page.selected.is_empty() {
            return;
        }
        let password = page
            .password
            .as_ref()
            .map(|input| input.read(cx).value().to_owned());
        if password.as_deref() == Some("") {
            return;
        }
        let attempt = page.deletion.begin(&page.selected);
        page.delete_error = None;
        let request = self
            .state
            .read(cx)
            .core()
            .delete_devices(attempt.targets.clone(), password);
        cx.spawn_in(window, async move |this, cx| {
            let result = request.await;
            this.update_in(cx, |this, window, cx| {
                let device = match this.screen() {
                    Some(Screen::Device(id)) => Some(id.clone()),
                    _ => None,
                };
                let page = &mut this.devices_page;
                let completion =
                    page.deletion
                        .finish(&attempt, &page.selected, device.as_deref(), result);
                let err = match completion {
                    Completion::Ignore => return,
                    Completion::ReloadList => {
                        // A newer form may even have reselected the same device.
                        page.load(&this.state, true, cx);
                        return;
                    }
                    Completion::Refresh { dismiss } => {
                        page.refresh(&this.state, cx);
                        if dismiss {
                            this.go_back(window, cx);
                        }
                        cx.notify();
                        return;
                    }
                    Completion::UpdateForm(err) => err,
                };
                if is_password_required(&err) {
                    let input = cx.new(|cx| {
                        TextInput::new(window, cx)
                            .kind(FieldKind::Password)
                            .placeholder(diddy_i18n::t!("Password"))
                            .masked(true)
                            .bare(true)
                            .text_size(kit::field_size(cx))
                    });
                    cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| {
                        match event {
                            InputEvent::PressEnter { .. } => {
                                this.sign_out_selected_devices(window, cx)
                            }
                            InputEvent::Change => cx.notify(),
                            _ => {}
                        }
                    })
                    .detach();
                    window.focus(&input.focus_handle(cx), cx);
                    page.password = Some(input);
                } else {
                    if let Some(input) = &page.password {
                        input.update(cx, |input, cx| input.set_value("", window, cx));
                    }
                    page.delete_error = Some(format!("{err:#}").into());
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// The red bar under the other devices while some are selected.
    fn device_sign_out_bar(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let page = &self.devices_page;
        let cancel = button(
            "devices-sign-out-cancel",
            diddy_i18n::t!("Cancel"),
            Tone::Quiet,
            cx.listener(|this, _, _, cx| {
                if !this.devices_page.deletion.busy {
                    this.devices_page.cancel_sign_out();
                    cx.notify();
                }
            }),
        );
        let needs_password = page
            .password
            .as_ref()
            .is_some_and(|input| input.read(cx).value().is_empty());
        let logout = if page.deletion.busy || needs_password {
            disabled_button(
                "devices-sign-out",
                diddy_i18n::t!("Log Out"),
                Tone::Critical,
            )
        } else {
            button(
                "devices-sign-out",
                diddy_i18n::t!("Log Out"),
                Tone::Critical,
                cx.listener(|this, _, window, cx| this.sign_out_selected_devices(window, cx)),
            )
        };
        h_flex()
            .w_full()
            .flex_wrap()
            .px(px(16.))
            .py(px(12.))
            .gap(px(16.))
            .rounded(crate::theme::radius::ROW)
            .border_1()
            .border_color(theme.danger)
            .bg(theme.danger.opacity(0.1))
            .child(
                v_flex()
                    .flex_1()
                    .min_w(fs(200.))
                    .gap(px(8.))
                    .child(
                        div()
                            .text_size(fs(12.))
                            .line_height(fs(16.))
                            .font_weight(FontWeight::BOLD)
                            .child(sign_out_summary(
                                page.selected.len(),
                                page.delete_error.as_deref(),
                            )),
                    )
                    .children(page.password.as_ref().map(|input| field(cx, input.clone()))),
            )
            .child(h_flex().flex_none().gap(px(8.)).child(cancel).child(logout))
            .into_any_element()
    }

    fn device_rename_form(&self, cx: &mut Context<Self>, input: &Entity<TextInput>) -> AnyElement {
        let theme = cx.theme().clone();
        let page = &self.devices_page;
        let save = if page.rename_busy {
            disabled_button("device-rename-save", diddy_i18n::t!("Save"), Tone::Primary)
        } else {
            button(
                "device-rename-save",
                diddy_i18n::t!("Save"),
                Tone::Primary,
                cx.listener(|this, _, _, cx| this.save_device_rename(cx)),
            )
        };
        let cancel = if page.rename_busy {
            disabled_button(
                "device-rename-cancel",
                diddy_i18n::t!("Cancel"),
                Tone::Secondary,
            )
        } else {
            button(
                "device-rename-cancel",
                diddy_i18n::t!("Cancel"),
                Tone::Secondary,
                cx.listener(|this, _, _, cx| {
                    this.devices_page.rename = None;
                    this.devices_page.rename_error = None;
                    cx.notify();
                }),
            )
        };
        v_flex()
            .w_full()
            .px(px(16.))
            .pb(px(14.))
            .gap(px(4.))
            .child(
                div()
                    .text_size(fs(12.))
                    .line_height(fs(16.))
                    .font_weight(FontWeight::MEDIUM)
                    .child(diddy_i18n::t!("Device Name")),
            )
            .child(
                h_flex()
                    .w_full()
                    .gap(px(8.))
                    .child(div().flex_1().min_w_0().child(field(cx, input.clone())))
                    .child(save)
                    .child(cancel),
            )
            .child(match &page.rename_error {
                Some(error) => error_line(cx, error.clone()),
                None => div()
                    .text_size(fs(12.))
                    .line_height(fs(16.))
                    .text_color(theme.muted_foreground)
                    .child(diddy_i18n::t!("Other people can see session names."))
                    .into_any_element(),
            })
            .into_any_element()
    }

    fn device_row(&self, cx: &mut Context<Self>, index: usize, device: &DeviceInfo) -> AnyElement {
        let theme = cx.theme().clone();
        let name = device_name(device).to_owned();
        let open = self.devices_page.expanded.as_deref() == Some(device.device_id.as_str());
        let id = device.device_id.clone();
        let toggle = IconButton::new(
            ("device-expand", index),
            if open {
                Icon::ChevronBottom
            } else {
                Icon::ChevronRight
            },
            if open {
                diddy_i18n::t!("Collapse")
            } else {
                diddy_i18n::t!("Device details")
            },
        )
        .on_click(cx.listener({
            let id = id.clone();
            move |this, _, _, cx| {
                this.devices_page.expanded =
                    if this.devices_page.expanded.as_deref() == Some(id.as_str()) {
                        None
                    } else {
                        Some(id.clone())
                    };
                cx.notify();
            }
        }));
        let page = &self.devices_page;
        let selected = page.selected.iter().any(|known| known == &id);
        let editing = page
            .rename
            .as_ref()
            .filter(|(renamed, _)| renamed == &id)
            .map(|(_, input)| input.clone());
        let edit = (!selected).then(|| {
            button(
                ("device-edit", index),
                diddy_i18n::t!("Edit"),
                Tone::Secondary,
                cx.listener({
                    let device = device.clone();
                    move |this, _, window, cx| this.start_device_rename(&device, window, cx)
                }),
            )
        });
        let after: AnyElement = if device.is_current {
            let logout = button(
                ("device-logout", index),
                diddy_i18n::t!("Log Out"),
                Tone::CriticalSoft,
                cx.listener(|this, _, _, cx| {
                    this.confirm_logout_from_devices(cx);
                }),
            );
            h_flex()
                .gap(px(8.))
                .child(logout)
                .children(edit)
                .into_any_element()
        } else {
            let verify = (!selected
                && !page.inviting
                && device.verified == Some(false)
                && self.state.read(cx).encryption.can_verify_another_device())
            .then(|| {
                button(
                    ("device-verify", index),
                    diddy_i18n::t!("Verify"),
                    Tone::Secondary,
                    cx.listener({
                        let id = id.clone();
                        move |this, _, _, cx| this.invite_device(id.clone(), cx)
                    }),
                )
            });
            let oauth = page.dashboard.is_some();
            let press = cx.listener({
                let id = id.clone();
                move |this: &mut Self, _: &gpui::ClickEvent, _: &mut Window, cx| {
                    if oauth {
                        this.device_sign_out_in_browser(id.clone(), cx);
                    } else {
                        this.toggle_device_sign_out(&id, cx);
                    }
                }
            });
            let delete = if selected {
                button(
                    ("device-delete", index),
                    diddy_i18n::t!("Undo"),
                    Tone::CriticalSoft,
                    press,
                )
                .into_any_element()
            } else {
                IconButton::new(
                    ("device-delete", index),
                    Icon::Delete,
                    diddy_i18n::t!("Log out this device"),
                )
                .danger()
                .on_click(press)
                .into_any_element()
            };
            h_flex()
                .gap(px(8.))
                .children(verify)
                .child(delete)
                .children(edit)
                .into_any_element()
        };
        let after = editing.is_none().then_some(after);
        v_flex()
            .w_full()
            .child(
                h_flex()
                    .w_full()
                    .flex_wrap()
                    .px(px(12.))
                    .py(px(10.))
                    .gap(px(8.))
                    .child(toggle)
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w(fs(180.))
                            .child(
                                div()
                                    .text_size(fs(13.))
                                    .line_height(fs(18.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(name),
                            )
                            .child(
                                h_flex()
                                    .gap(px(4.))
                                    .text_size(fs(12.))
                                    .line_height(fs(16.))
                                    .child(
                                        div()
                                            .text_color(theme.muted_foreground)
                                            .child(diddy_i18n::t!("Last activity:")),
                                    )
                                    .child(last_activity(device)),
                            ),
                    )
                    .children(after),
            )
            .when(open, |el| {
                el.child(
                    v_flex()
                        .px(px(16.))
                        .pb(px(14.))
                        .pl(px(52.))
                        .gap(px(2.))
                        .text_size(fs(12.))
                        .line_height(fs(16.))
                        .text_color(theme.muted_foreground)
                        .child(diddy_i18n::t!("Device ID: {{id}}", id = device.device_id))
                        .children(
                            device
                                .last_seen_ip
                                .as_ref()
                                .map(|ip| diddy_i18n::t!("IP address: {{ip}}", ip = ip)),
                        )
                        .children(device.verified.map(|verified| {
                            if verified {
                                diddy_i18n::t!("Verified")
                            } else {
                                diddy_i18n::t!("Unverified")
                            }
                            .to_owned()
                        })),
                )
            })
            .when_some(editing, |el, input| {
                el.child(self.device_rename_form(cx, &input))
            })
            .when(selected, |el| el.bg(theme.danger.opacity(0.1)))
            .into_any_element()
    }

    fn confirm_logout_from_devices(&mut self, cx: &mut Context<Self>) {
        self.security
            .update(cx, |security, cx| security.request_logout(cx));
    }

    pub(super) fn devices_page(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let security = self.device_security(cx);

        // This device and the others.
        let (this_device, others) = match &self.devices_page.devices {
            Some(Ok(devices)) => {
                let this = devices.iter().find(|d| d.is_current).cloned();
                let others: Vec<_> = devices.iter().filter(|d| !d.is_current).cloned().collect();
                (Some(Ok(this)), Some(Ok(others)))
            }
            Some(Err(error)) => (Some(Err(error.clone())), Some(Err(error.clone()))),
            None => (None, None),
        };
        let this_rows: Vec<AnyElement> = match this_device {
            Some(Ok(Some(device))) => vec![self.device_row(cx, 0, &device)],
            Some(Ok(None)) => vec![row(
                cx,
                diddy_i18n::t!("This device is not in the list."),
                None,
                None,
            )],
            Some(Err(error)) => vec![
                div()
                    .px(px(16.))
                    .py(px(14.))
                    .child(error_line(cx, error))
                    .into_any_element(),
            ],
            None => vec![row(cx, diddy_i18n::t!("Loading…"), None, None)],
        };
        let this_device = section(diddy_i18n::t!("This Device"), vec![card(cx, this_rows)]);
        let other_rows: Vec<AnyElement> = match others {
            Some(Ok(devices)) if devices.is_empty() => {
                vec![row(cx, diddy_i18n::t!("No other devices."), None, None)]
            }
            Some(Ok(devices)) => devices
                .iter()
                .enumerate()
                .map(|(index, device)| self.device_row(cx, index + 1, device))
                .collect(),
            Some(Err(error)) => vec![
                div()
                    .px(px(16.))
                    .py(px(14.))
                    .child(error_line(cx, error))
                    .into_any_element(),
            ],
            None => vec![row(cx, diddy_i18n::t!("Loading…"), None, None)],
        };
        let mut other_cards = Vec::new();
        if let Some(url) = self.devices_page.dashboard.clone() {
            let open = button(
                "devices-dashboard",
                diddy_i18n::t!("Open"),
                Tone::Secondary,
                move |_, _, cx| cx.open_url(&url),
            );
            other_cards.push(card(
                cx,
                vec![row(
                    cx,
                    diddy_i18n::t!("Device Dashboard"),
                    Some(
                        diddy_i18n::t!("Sessions are managed on your identity provider’s website.")
                            .into(),
                    ),
                    Some(open.into_any_element()),
                )],
            ));
        }
        other_cards.push(card(cx, other_rows));
        if let Some(error) = self.devices_page.error.clone() {
            other_cards.push(error_line(cx, error));
        }
        if !self.devices_page.selected.is_empty() {
            other_cards.push(self.device_sign_out_bar(cx));
        }
        let other_devices = section(diddy_i18n::t!("Other Devices"), other_cards);

        let local_backup = self.local_backup_section(cx);
        vec![security, this_device, other_devices, local_backup]
    }
}

/// The devices on a phone: a list, and a page for each.
impl SettingsView {
    fn known_device(&self, id: &str) -> Option<&DeviceInfo> {
        let devices = self.devices_page.devices.as_ref()?.as_ref().ok()?;
        devices.iter().find(|device| device.device_id == id)
    }

    /// Whether this device is verified, for the list of the pages.
    pub(super) fn verification_value(&self, cx: &gpui::App) -> Option<SharedString> {
        Some(match self.state.read(cx).encryption.device {
            DeviceVerification::Verified => diddy_i18n::t!("Verified").into(),
            DeviceVerification::Unverified => diddy_i18n::t!("Not verified").into(),
            DeviceVerification::Unknown => return None,
        })
    }

    pub(super) fn devices_cells(&self, cx: &mut Context<Self>) -> Vec<Cells> {
        let cell = |device: &DeviceInfo, cx: &mut Context<Self>| {
            let id = device.device_id.clone();
            let unverified = device.verified == Some(false);
            Cell::new(
                SharedString::from(format!("device-{id}")),
                device_name(device).to_owned(),
            )
            .detail(Some(if device.is_current {
                diddy_i18n::t!("In use now").into()
            } else {
                last_activity(device).into()
            }))
            .value(unverified.then(|| diddy_i18n::t!("Not verified").into()))
            .end(End::Chevron)
            .on_press(cx.listener(move |this, _, window, cx| {
                this.push(Screen::Device(id.clone()), window, cx)
            }))
        };
        let mut groups = Vec::new();
        match &self.devices_page.devices {
            None => groups.push(
                Cells::new()
                    .cell(Cell::new("devices-loading", diddy_i18n::t!("Loading…")).end(End::Busy)),
            ),
            Some(Err(error)) => groups.push(Cells::new().error(Some(error.clone()))),
            Some(Ok(devices)) => {
                let (own, others): (Vec<_>, Vec<_>) =
                    devices.iter().partition(|device| device.is_current);
                let own: Vec<_> = own.into_iter().map(|device| cell(device, cx)).collect();
                groups.push(Cells::titled(diddy_i18n::t!("This Device")).cells(own));
                let others: Vec<_> = others.into_iter().map(|device| cell(device, cx)).collect();
                let other = Cells::titled(diddy_i18n::t!("Other Devices"));
                groups.push(if others.is_empty() {
                    other.cell(Cell::new(
                        "devices-none",
                        diddy_i18n::t!("No other devices."),
                    ))
                } else {
                    other.cells(others)
                });
            }
        }
        if let Some(url) = self.devices_page.dashboard.clone() {
            groups.push(
                Cells::new()
                    .cell(
                        Cell::new("devices-dashboard", diddy_i18n::t!("Device Dashboard"))
                            .end(End::Chevron)
                            .on_press(move |_, _, cx| cx.open_url(&url)),
                    )
                    .note(diddy_i18n::t!(
                        "Sessions are managed on your identity provider’s website."
                    )),
            );
        }
        groups.push(Cells::new().error(self.devices_page.error.clone()));
        groups
    }

    pub(super) fn device_cells(&self, id: &str, cx: &mut Context<Self>) -> Vec<Cells> {
        let theme = cx.theme().clone();
        let Some(device) = self.known_device(id).cloned() else {
            let missing = match self.devices_page.devices {
                None => Cell::new("device-loading", diddy_i18n::t!("Loading…")).end(End::Busy),
                Some(_) => Cell::new(
                    "device-missing",
                    diddy_i18n::t!("This device is not in the list."),
                ),
            };
            return vec![Cells::new().cell(missing)];
        };
        let page = &self.devices_page;
        let editing = page
            .rename
            .as_ref()
            .filter(|(renamed, _)| renamed == id)
            .map(|(_, input)| input.clone());
        let name = match editing {
            Some(input) => {
                let save = cells::word(
                    "device-rename-save",
                    diddy_i18n::t!("Save"),
                    !page.rename_busy,
                    &theme,
                    cx.listener(|this, _, _, cx| this.save_device_rename(cx)),
                );
                cells::field("device-name", None, input, End::Own(save), &theme)
            }
            None => {
                let edited = device.clone();
                Cell::new("device-name", diddy_i18n::t!("Name"))
                    .value(Some(device_name(&device).to_owned().into()))
                    .end(End::Chevron)
                    .on_press(cx.listener(move |this, _, window, cx| {
                        this.start_device_rename(&edited, window, cx)
                    }))
            }
        };
        let fact = |id: &'static str, title: &'static str, value: String| {
            Cell::new(id, title).value(Some(value.into()))
        };
        let mut facts = vec![
            fact(
                "device-id",
                diddy_i18n::t!("Device ID"),
                device.device_id.clone(),
            ),
            fact(
                "device-activity",
                diddy_i18n::t!("Last activity"),
                last_activity(&device),
            ),
        ];
        facts.extend(
            device
                .last_seen_ip
                .clone()
                .map(|ip| fact("device-ip", diddy_i18n::t!("IP address"), ip)),
        );
        facts.extend(device.verified.map(|verified| {
            let value = if verified {
                diddy_i18n::t!("Verified")
            } else {
                diddy_i18n::t!("Not verified")
            };
            fact(
                "device-verified",
                diddy_i18n::t!("Device verification"),
                value.to_owned(),
            )
        }));
        let mut actions = Cells::new().error(page.error.clone());
        if device.is_current && device.verified == Some(false) {
            actions = actions.cell(
                Cell::new("device-verify", diddy_i18n::t!("Verify this session"))
                    .color(theme.primary)
                    .on_press(cx.listener(|this, _, window, cx| {
                        this.security
                            .update(cx, |security, cx| security.open_verify(window, cx));
                    })),
            );
        } else if device.verified == Some(false)
            && self.state.read(cx).encryption.can_verify_another_device()
        {
            let id = device.device_id.clone();
            let verify = Cell::new("device-verify", diddy_i18n::t!("Verify"));
            actions = actions.cell(if page.inviting {
                verify.end(End::Busy)
            } else {
                verify
                    .color(theme.primary)
                    .on_press(cx.listener(move |this, _, _, cx| this.invite_device(id.clone(), cx)))
            });
        }
        vec![
            Cells::new()
                .cell(name)
                .note(diddy_i18n::t!("Other people can see session names."))
                .error(page.rename_error.clone()),
            Cells::new().cells(facts),
            actions,
            self.device_sign_out_cells(&device, cx),
        ]
    }

    /// Logging a device out, with the password of the account if the server wants it.
    fn device_sign_out_cells(&self, device: &DeviceInfo, cx: &mut Context<Self>) -> Cells {
        let theme = cx.theme().clone();
        let page = &self.devices_page;
        let log_out = Cell::new("device-log-out", diddy_i18n::t!("Log Out"));
        if page.deletion.busy {
            return Cells::new().cell(log_out.color(theme.muted_foreground).end(End::Busy));
        }
        let failed = page
            .delete_error
            .as_deref()
            .map(|error| sign_out_summary(1, Some(error)).into());
        if let Some(password) = page.password.clone().filter(|_| !device.is_current) {
            let typed = !password.read(cx).value().is_empty();
            let send = cells::word(
                "device-log-out-password",
                diddy_i18n::t!("Log Out"),
                typed,
                &theme,
                cx.listener(|this, _, window, cx| this.sign_out_selected_devices(window, cx)),
            );
            return Cells::new()
                .cell(cells::field(
                    "device-password",
                    None,
                    password,
                    End::Own(send),
                    &theme,
                ))
                .note(diddy_i18n::t!(
                    "Enter the password of your account to log this device out."
                ))
                .error(failed);
        }
        let (id, name) = (device.device_id.clone(), device_name(device).to_owned());
        let (current, in_browser) = (device.is_current, page.dashboard.is_some());
        let log_out = log_out
            .color(theme.danger)
            .on_press(cx.listener(move |this, _, _, cx| {
                if current {
                    return this.confirm_logout_from_devices(cx);
                }
                if in_browser {
                    return this.device_sign_out_in_browser(id.clone(), cx);
                }
                let id = id.clone();
                this.ask(
                    Ask::new(diddy_i18n::t!("Log Out"), move |this, window, cx| {
                        this.devices_page.selected = vec![id.clone()];
                        this.sign_out_selected_devices(window, cx);
                    })
                    .title(name.clone())
                    .text(diddy_i18n::t!(
                        "This device has to sign in again to be used."
                    )),
                    cx,
                );
            }));
        Cells::new().cell(log_out).error(failed)
    }

    /// Forgets what was begun on the page of a device.
    pub(super) fn leave_device(&mut self) {
        self.devices_page.cancel_sign_out();
        self.devices_page.rename = None;
        self.devices_page.rename_error = None;
        self.devices_page.error = None;
    }

    /// Verification, keys and recovery.
    pub(super) fn security_cells(&self, cx: &mut Context<Self>) -> Vec<Cells> {
        let theme = cx.theme().clone();
        let status = self.state.read(cx).encryption;
        let inline = self
            .security
            .update(cx, |security, cx| security.inline_recovery(cx));
        let busy = inline.is_some();
        let rows =
            security_rows(status).into_iter().enumerate().map(
                |(index, (name, description, action))| {
                    let cell =
                        Cell::new(("security", index), name).detail(Some(description.into()));
                    match action.filter(|_| !busy) {
                        Some(action) => cell.end(End::Chevron).on_press(cx.listener(
                            move |this, _, window, cx| this.run_security(action, window, cx),
                        )),
                        None => cell,
                    }
                },
            );
        let rows: Vec<_> = rows.collect();
        let refresh = Cell::new(
            "security-refresh",
            if self.devices_page.refreshing {
                diddy_i18n::t!("Refreshing…")
            } else {
                diddy_i18n::t!("Refresh")
            },
        );
        let refresh = if self.devices_page.refreshing {
            refresh.end(End::Busy)
        } else {
            refresh
                .color(theme.primary)
                .on_press(cx.listener(|this, _, _, cx| this.refresh_security(cx)))
        };
        let mut groups = vec![Cells::new().cells(rows)];
        groups.extend(inline.map(|inline| Cells::new().cell(Cell::own("recovery", inline))));
        groups.push(
            Cells::new()
                .cell(refresh)
                .error(self.devices_page.security_error.clone()),
        );
        groups
    }
}

fn device_name(device: &DeviceInfo) -> &str {
    device.display_name.as_deref().unwrap_or(&device.device_id)
}

#[cfg(test)]
mod spec;

#[cfg(test)]
mod tests {
    use super::*;

    fn device(id: &str) -> DeviceInfo {
        DeviceInfo {
            device_id: id.to_owned(),
            display_name: None,
            last_seen_ts: None,
            last_seen_ip: None,
            is_current: false,
            verified: None,
        }
    }

    #[test]
    fn stale_success_updates_the_list_without_clearing_a_new_form() {
        let mut page = DevicesState::default();
        page.selected.push("A".into());
        let old = page.deletion.begin(&page.selected);
        page.cancel_sign_out();
        page.selected.push("A".into());
        page.delete_error = Some("retry".into());
        assert_eq!(
            page.deletion
                .finish(&old, &page.selected, Some("A"), Ok::<_, ()>(())),
            Completion::ReloadList
        );
        page.arrived(Ok(vec![]), true);
        assert!(matches!(page.devices, Some(Ok(list)) if list.is_empty()));
        assert_eq!(page.selected, ["A"]);
        assert_eq!(page.delete_error.as_deref(), Some("retry"));
    }

    #[test]
    fn logout_checks_the_whole_selection_and_the_open_device() {
        let mut deletion = Deletion::default();
        let ids = ["A".into(), "B".into()];
        let attempt = deletion.begin(&ids);
        assert_eq!(
            deletion.finish(&attempt, &ids[..1], None, Err("password")),
            Completion::Ignore
        );
        assert_eq!(
            deletion.finish(&attempt, &ids, Some("C"), Ok::<_, ()>(())),
            Completion::ReloadList
        );
        assert!(deletion.busy);
        assert_eq!(
            deletion.finish(&attempt, &ids, None, Ok::<_, ()>(())),
            Completion::Refresh { dismiss: false }
        );
    }

    #[test]
    fn a_newer_list_leaves_the_page_as_it_was() {
        let mut page = DevicesState::default();
        page.arrived(Ok(vec![device("A"), device("B")]), false);
        page.expanded = Some("A".into());
        page.selected = vec!["A".into(), "B".into()];
        // One device is new, one is gone.
        page.arrived(Ok(vec![device("A"), device("C")]), false);
        assert_eq!(page.selected, ["A"]);
        assert_eq!(page.expanded.as_deref(), Some("A"));
        page.arrived(Err("offline".into()), false);
        assert!(matches!(&page.devices, Some(Ok(devices)) if devices.len() == 2));
        // Not while they are being logged out.
        page.deletion.busy = true;
        page.arrived(Ok(vec![]), false);
        assert_eq!(page.selected, ["A"]);
    }

    #[test]
    fn security_actions_follow_key_availability() {
        let mut status = EncryptionStatus {
            device: DeviceVerification::Unverified,
            recovery: RecoveryStatus::Disabled,
            ..Default::default()
        };
        let rows = security_rows(status);
        assert_eq!(
            rows.map(|row| row.0),
            [
                "Device verification",
                "Cross-signing",
                "Key backup",
                "Recovery"
            ]
        );
        assert_eq!(rows[1].2, Some(SecurityAction::SetUp));
        assert_eq!(rows[3].2, Some(SecurityAction::Enable));

        status.has_identity = true;
        assert_eq!(security_rows(status)[1].2, Some(SecurityAction::Continue));
        assert_eq!(security_rows(status)[3].2, None);
        status.recovery = RecoveryStatus::Incomplete;
        assert_eq!(security_rows(status)[3].2, Some(SecurityAction::Unlock));
        status.recovery = RecoveryStatus::Enabled;
        status.device = DeviceVerification::Verified;
        status.backup = BackupStatus::Downloading;
        let rows = security_rows(status);
        assert_eq!(rows[0].2, None);
        assert!(rows[2].1.contains("Downloading"));
        assert_eq!(rows[3].2, Some(SecurityAction::Manage));
    }

    #[test]
    fn sign_out_bar_names_the_count_or_the_error() {
        assert_eq!(
            sign_out_summary(2, None),
            "Log out selected devices. (2 selected)"
        );
        assert_eq!(
            sign_out_summary(1, Some("Wrong password.")),
            "Failed to log out devices! Please try again. Wrong password."
        );
    }
}
