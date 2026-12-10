//! Settings → Devices: verifying this device, the account's devices and the
//! encryption keys (recovery, backup, local backup).

use diddy_core::{
    BackupStatus, DeviceAccountAction, DeviceInfo, DeviceVerification, RecoveryStatus,
    is_password_required,
};
use gpui::prelude::*;
use gpui::{
    AnyElement, Context, Entity, Focusable as _, FontWeight, SharedString, Window, div, px,
};

use super::SettingsView;
use super::kit::{
    Tone, button, card, disabled_button, error_line, field, fs, icon_square, pill, row, section,
};
use crate::components::{InputEvent, TextInput, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::state::AppState;
use crate::theme::ActiveTheme as _;
use crate::timeline_model::{local_clock_label, local_day_label};

#[derive(Default)]
pub struct DevicesState {
    /// `None` while loading.
    devices: Option<Result<Vec<DeviceInfo>, SharedString>>,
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
    deleting: bool,
    delete_error: Option<SharedString>,
    /// The issuer's device list for OAuth sessions, which log devices out
    /// there ("Device Dashboard").
    dashboard: Option<String>,
}

impl DevicesState {
    pub fn refresh(&mut self, state: &Entity<AppState>, cx: &mut Context<SettingsView>) {
        self.devices = None;
        self.expanded = None;
        self.error = None;
        self.rename = None;
        self.rename_busy = false;
        self.rename_error = None;
        self.cancel_sign_out();
        let core = state.read(cx).core();
        let request = core.devices();
        let dashboard = core.device_account_url(DeviceAccountAction::List, None);
        cx.spawn(async move |this, cx| {
            let result = request.await;
            let dashboard = dashboard.await.ok().flatten();
            this.update(cx, |this, cx| {
                this.devices_page.devices = Some(result.map_err(|e| format!("{e:#}").into()));
                this.devices_page.dashboard = dashboard;
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn cancel_sign_out(&mut self) {
        self.selected.clear();
        self.password = None;
        self.deleting = false;
        self.delete_error = None;
    }
}

/// The line of the log out bar: what is selected, or why it failed.
fn sign_out_summary(selected: usize, error: Option<&str>) -> String {
    match error {
        Some(error) => format!("Failed to logout devices! Please try again. {error}"),
        None => format!("Logout from selected devices. ({selected} selected)"),
    }
}

fn last_activity(device: &DeviceInfo) -> String {
    match device.last_seen_ts {
        Some(ts) => format!("{} {}", local_day_label(ts), local_clock_label(ts)),
        None => "Unknown".to_owned(),
    }
}

impl SettingsView {
    fn device_change(
        &mut self,
        request: impl FnOnce(&diddy_core::Core) -> diddy_core::CoreFuture<()>,
        cx: &mut Context<Self>,
    ) {
        self.devices_page.error = None;
        let request = request(self.state.read(cx).core());
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| {
                match result {
                    // The list may have changed.
                    Ok(()) => this.devices_page.refresh(&this.state, cx),
                    Err(err) => this.devices_page.error = Some(format!("{err:#}").into()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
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
                .placeholder(device.device_id.clone())
                .default_value(name)
                .bare(true)
                .text_size(13.)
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
        // As the previous client: an empty or unchanged name does nothing.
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
        if page.deleting {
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
        if page.deleting || page.selected.is_empty() {
            return;
        }
        let password = page
            .password
            .as_ref()
            .map(|input| input.read(cx).value().to_owned());
        if password.as_deref() == Some("") {
            return;
        }
        page.deleting = true;
        page.delete_error = None;
        let request = self
            .state
            .read(cx)
            .core()
            .delete_devices(page.selected.clone(), password);
        cx.spawn_in(window, async move |this, cx| {
            let result = request.await;
            this.update_in(cx, |this, window, cx| {
                let page = &mut this.devices_page;
                page.deleting = false;
                match result {
                    Ok(()) => this.devices_page.refresh(&this.state, cx),
                    Err(err) if is_password_required(&err) => {
                        let input = cx.new(|cx| {
                            TextInput::new(window, cx)
                                .placeholder("Password")
                                .masked(true)
                                .bare(true)
                                .text_size(13.)
                        });
                        cx.subscribe_in(
                            &input,
                            window,
                            |this, _, event: &InputEvent, window, cx| match event {
                                InputEvent::PressEnter { .. } => {
                                    this.sign_out_selected_devices(window, cx)
                                }
                                InputEvent::Change => cx.notify(),
                                _ => {}
                            },
                        )
                        .detach();
                        window.focus(&input.focus_handle(cx), cx);
                        page.password = Some(input);
                    }
                    Err(err) => {
                        if let Some(input) = &page.password {
                            input.update(cx, |input, cx| input.set_value("", window, cx));
                        }
                        page.delete_error = Some(format!("{err:#}").into());
                    }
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
            cx,
            "devices-sign-out-cancel",
            "Cancel",
            Tone::Quiet,
            cx.listener(|this, _, _, cx| {
                if !this.devices_page.deleting {
                    this.devices_page.cancel_sign_out();
                    cx.notify();
                }
            }),
        );
        let needs_password = page
            .password
            .as_ref()
            .is_some_and(|input| input.read(cx).value().is_empty());
        let logout = if page.deleting || needs_password {
            disabled_button(cx, "devices-sign-out", "Logout", Tone::Critical)
        } else {
            button(
                cx,
                "devices-sign-out",
                "Logout",
                Tone::Critical,
                cx.listener(|this, _, window, cx| this.sign_out_selected_devices(window, cx)),
            )
        };
        h_flex()
            .w_full()
            .px(px(16.))
            .py(px(8.))
            .gap(px(16.))
            .rounded(px(12.))
            .border_1()
            .border_color(theme.danger)
            .bg(theme.danger.opacity(0.1))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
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
            .child(
                h_flex()
                    .flex_none()
                    .gap(px(8.))
                    .child(cancel.text_color(theme.danger))
                    .child(logout),
            )
            .into_any_element()
    }

    fn device_rename_form(&self, cx: &mut Context<Self>, input: &Entity<TextInput>) -> AnyElement {
        let theme = cx.theme().clone();
        let page = &self.devices_page;
        let save = if page.rename_busy {
            disabled_button(cx, "device-rename-save", "Save", Tone::Primary)
        } else {
            button(
                cx,
                "device-rename-save",
                "Save",
                Tone::Primary,
                cx.listener(|this, _, _, cx| this.save_device_rename(cx)),
            )
        };
        let cancel = if page.rename_busy {
            disabled_button(cx, "device-rename-cancel", "Cancel", Tone::Secondary)
        } else {
            button(
                cx,
                "device-rename-cancel",
                "Cancel",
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
                    .child("Device Name"),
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
                    .child("Device names are visible to public.")
                    .into_any_element(),
            })
            .into_any_element()
    }

    fn device_row(&self, cx: &mut Context<Self>, index: usize, device: &DeviceInfo) -> AnyElement {
        let theme = cx.theme().clone();
        let name = device
            .display_name
            .clone()
            .unwrap_or_else(|| device.device_id.clone());
        let open = self.devices_page.expanded.as_deref() == Some(device.device_id.as_str());
        let id = device.device_id.clone();
        let toggle = icon_square(
            cx,
            ("device-expand", index),
            if open {
                Icon::ChevronBottom
            } else {
                Icon::ChevronRight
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
            pill(
                cx,
                ("device-edit", index),
                "Edit",
                Tone::Secondary,
                cx.listener({
                    let device = device.clone();
                    move |this, _, window, cx| this.start_device_rename(&device, window, cx)
                }),
            )
        });
        let after: AnyElement = if device.is_current {
            let logout = pill(
                cx,
                ("device-logout", index),
                "Logout",
                Tone::Secondary,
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
            let oauth = page.dashboard.is_some();
            let delete = (if selected {
                div()
                    .id(("device-delete", index))
                    .h(px(24.))
                    .px(px(12.))
                    .flex()
                    .items_center()
                    .rounded_full()
                    .cursor_pointer()
                    .text_size(fs(12.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.danger)
                    .hover(|el| el.bg(theme.danger.opacity(0.1)))
                    .child("Undo")
            } else {
                div()
                    .id(("device-delete", index))
                    .h(px(24.))
                    .px(px(12.))
                    .flex()
                    .items_center()
                    .rounded_full()
                    .cursor_pointer()
                    .hover(|el| el.bg(theme.ghost_hover))
                    .child(icon(Icon::Delete, px(14.)))
            })
            .on_click(cx.listener({
                let id = id.clone();
                move |this, _, _, cx| {
                    if oauth {
                        this.device_sign_out_in_browser(id.clone(), cx);
                    } else {
                        this.toggle_device_sign_out(&id, cx);
                    }
                }
            }));
            h_flex()
                .gap(px(8.))
                .child(delete)
                .children(edit)
                .into_any_element()
        };
        let after = editing.is_none().then_some(after);
        let toggle = if selected {
            toggle.border_1().border_color(theme.danger)
        } else {
            toggle
        };
        v_flex()
            .w_full()
            .child(
                h_flex()
                    .w_full()
                    .px(px(16.))
                    .py(px(14.))
                    .gap(px(12.))
                    .child(toggle)
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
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
                                            .child("Last activity:"),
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
                        .pl(px(60.))
                        .gap(px(2.))
                        .text_size(fs(12.))
                        .line_height(fs(16.))
                        .text_color(theme.muted_foreground)
                        .child(format!("Device ID: {}", device.device_id))
                        .children(
                            device
                                .last_seen_ip
                                .as_ref()
                                .map(|ip| format!("IP address: {ip}")),
                        )
                        .children(device.verified.map(|verified| {
                            if verified { "Verified" } else { "Unverified" }.to_owned()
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
        self.confirm_logout = true;
        cx.notify();
    }

    pub(super) fn devices_page(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let theme = cx.theme().clone();
        let status = self.state.read(cx).encryption;

        // Security: device verification.
        let verify_row = match status.device {
            DeviceVerification::Verified => row(
                cx,
                "Device Verification",
                Some("This device is verified and can read your encrypted messages.".into()),
                Some(
                    h_flex()
                        .gap(px(6.))
                        .text_size(fs(13.))
                        .text_color(theme.success)
                        .child(icon(Icon::Check, px(16.)))
                        .child("Verified")
                        .into_any_element(),
                ),
            ),
            _ => row(
                cx,
                "Device Verification",
                Some("To verify device identity and grant access to encrypted messages.".into()),
                Some(
                    button(
                        cx,
                        "verify-device",
                        "Enable",
                        Tone::Primary,
                        cx.listener(|this, _, window, cx| {
                            this.security
                                .update(cx, |security, cx| security.open_verify(window, cx));
                        }),
                    )
                    .into_any_element(),
                ),
            ),
        };
        let security = section("Security", vec![card(cx, vec![verify_row])]);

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
            Some(Ok(None)) => vec![row(cx, "This device is not in the list.", None, None)],
            Some(Err(error)) => vec![
                div()
                    .px(px(16.))
                    .py(px(14.))
                    .child(error_line(cx, error))
                    .into_any_element(),
            ],
            None => vec![row(cx, "Loading…", None, None)],
        };
        let this_device = section("This Device", vec![card(cx, this_rows)]);
        let other_rows: Vec<AnyElement> = match others {
            Some(Ok(devices)) if devices.is_empty() => {
                vec![row(cx, "No other devices.", None, None)]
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
            None => vec![row(cx, "Loading…", None, None)],
        };
        let mut other_cards = Vec::new();
        if let Some(url) = self.devices_page.dashboard.clone() {
            let open = button(
                cx,
                "devices-dashboard",
                "Open",
                Tone::Secondary,
                move |_, _, cx| cx.open_url(&url),
            );
            other_cards.push(card(
                cx,
                vec![row(
                    cx,
                    "Device Dashboard",
                    Some("Manage your devices on OIDC dashboard.".into()),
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
        let other_devices = section("Other Devices", other_cards);

        // Encryption and recovery.
        let manage = |cx: &mut Context<Self>, id: &'static str, label: &'static str| {
            button(
                cx,
                id,
                label,
                Tone::Secondary,
                cx.listener(|this, _, window, cx| {
                    this.security
                        .update(cx, |security, cx| security.open_panel(window, cx));
                }),
            )
            .into_any_element()
        };
        let recovery_text = match status.recovery {
            RecoveryStatus::Enabled => "On: this device has the recovery secrets.",
            RecoveryStatus::Incomplete => "On, but this device still needs the recovery key.",
            RecoveryStatus::Disabled => "Not set up.",
            RecoveryStatus::Unknown => "Checking…",
        };
        let backup_text = match status.backup {
            BackupStatus::Enabled | BackupStatus::Downloading => {
                "On: your room keys are backed up."
            }
            BackupStatus::Busy => "Working on it…",
            BackupStatus::Inactive => "Off.",
        };
        let cross_text = if status.cross_signing.is_complete() {
            "Set up."
        } else if status.has_identity {
            "Set up, but this device lacks the keys."
        } else {
            "Not set up."
        };
        let manage_button = manage(cx, "manage-recovery", "Manage");
        let verify_button = status.needs_verification().then(|| {
            button(
                cx,
                "verify-device-2",
                "Verify",
                Tone::Secondary,
                cx.listener(|this, _, window, cx| {
                    this.security
                        .update(cx, |security, cx| security.open_verify(window, cx));
                }),
            )
            .into_any_element()
        });
        let encryption_rows = vec![
            row(
                cx,
                "Verify this device",
                Some(
                    if status.needs_verification() {
                        "Compare emoji or scan a code with another device."
                    } else {
                        "Verified."
                    }
                    .into(),
                ),
                verify_button,
            ),
            row(cx, "Cross-signing", Some(cross_text.into()), None),
            row(cx, "Key backup", Some(backup_text.into()), None),
            row(
                cx,
                "Recovery (Secret Storage)",
                Some(recovery_text.into()),
                Some(manage_button),
            ),
        ];
        let encryption = section("Encryption & Recovery", vec![card(cx, encryption_rows)]);

        let local_backup = self.local_backup_section(cx);
        vec![
            security,
            this_device,
            other_devices,
            encryption,
            local_backup,
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::sign_out_summary;

    #[test]
    fn sign_out_bar_names_the_count_or_the_error() {
        assert_eq!(
            sign_out_summary(2, None),
            "Logout from selected devices. (2 selected)"
        );
        assert_eq!(
            sign_out_summary(1, Some("Wrong password.")),
            "Failed to logout devices! Please try again. Wrong password."
        );
    }
}
