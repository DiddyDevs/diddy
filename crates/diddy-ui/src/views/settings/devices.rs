//! Settings → Devices: verifying this device, the account's devices and the
//! encryption keys (recovery, backup, local backup).

use diddy_core::{BackupStatus, DeviceInfo, DeviceVerification, RecoveryStatus};
use gpui::prelude::*;
use gpui::{AnyElement, Context, Entity, FontWeight, SharedString, Window, div, px};

use super::SettingsView;
use super::kit::{Tone, button, card, error_line, fs, icon_square, pill, row, section};
use crate::components::{h_flex, icon, v_flex};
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
}

impl DevicesState {
    pub fn refresh(&mut self, state: &Entity<AppState>, cx: &mut Context<SettingsView>) {
        self.devices = None;
        self.expanded = None;
        self.error = None;
        let request = state.read(cx).core().devices();
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| {
                this.devices_page.devices = Some(result.map_err(|e| format!("{e:#}").into()));
                cx.notify();
            })
            .ok();
        })
        .detach();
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
        let edit = pill(
            cx,
            ("device-edit", index),
            "Edit",
            Tone::Secondary,
            cx.listener({
                let id = id.clone();
                let name = name.clone();
                move |this, _, _, cx| {
                    let (id, name) = (id.clone(), name.clone());
                    this.device_change(|core| core.rename_device(id, name), cx);
                }
            }),
        );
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
                .child(edit)
                .into_any_element()
        } else {
            let delete = div()
                .id(("device-delete", index))
                .h(px(24.))
                .px(px(12.))
                .flex()
                .items_center()
                .rounded_full()
                .cursor_pointer()
                .hover(|el| el.bg(theme.ghost_hover))
                .child(icon(Icon::Delete, px(14.)))
                .on_click(cx.listener({
                    let id = id.clone();
                    move |this, _, _, cx| {
                        let id = id.clone();
                        this.device_change(|core| core.delete_devices(vec![id], None), cx);
                    }
                }));
            h_flex()
                .gap(px(8.))
                .child(delete)
                .child(edit)
                .into_any_element()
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
                    .child(after),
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
        let mut other_cards = vec![card(cx, other_rows)];
        if let Some(error) = self.devices_page.error.clone() {
            other_cards.push(error_line(cx, error));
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

        // Local backup.
        let export = button(
            cx,
            "export-keys",
            "Export",
            Tone::Secondary,
            cx.listener(|this, _, _, cx| {
                this.device_change(
                    |core| core.export_room_keys(std::path::PathBuf::new(), String::new()),
                    cx,
                );
            }),
        );
        let import = button(
            cx,
            "import-keys",
            "Import",
            Tone::Secondary,
            cx.listener(|this, _, _, cx| {
                this.device_change(
                    |core| {
                        let import =
                            core.import_room_keys(std::path::PathBuf::new(), String::new());
                        Box::pin(async move { import.await.map(|_| ()) })
                    },
                    cx,
                );
            }),
        );
        let local_backup = section(
            "Local Backup",
            vec![card(
                cx,
                vec![
                    row(
                        cx,
                        "Export Messages Data",
                        Some(
                            "Save your encryption keys to a file, protected with a passphrase."
                                .into(),
                        ),
                        Some(export.into_any_element()),
                    ),
                    row(
                        cx,
                        "Import Messages Data",
                        Some("Load encryption keys from a file to read old messages.".into()),
                        Some(import.into_any_element()),
                    ),
                ],
            )],
        );
        vec![
            security,
            this_device,
            other_devices,
            encryption,
            local_backup,
        ]
    }
}
