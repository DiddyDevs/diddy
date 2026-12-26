//! "Upgrade Room" / "Upgrade Space" under "Advanced Options" of the General
//! page: the room's version and a button that opens a dialog with the
//! server's room versions and a last question. Once the room has been
//! replaced the row says so and leads to the new room. The rules and wording
//! are [`crate::room_upgrade_model`]; the request is
//! [`diddy_core::room_upgrade`].

use diddy_core::room_access::via_servers;
use diddy_core::{RoomAddress, RoomSetting, RoomSettings, RoomVersions};
use gpui::prelude::*;
use gpui::{AnyElement, Context, SharedString, div, px};

use super::RoomSettingsDialog;
use crate::components::{Modal, Spinner, h_flex, v_flex};
use crate::room_upgrade_model::{
    IRREVERSIBLE, confirm_text, confirm_title, current_version_text, default_version, dialog_title,
    join_label, open_label, replaced_text, row_title, upgraded_title, version_options,
};
use crate::theme::ActiveTheme as _;
use crate::views::settings::kit::{self, Tone, fs};

/// What the section keeps between renders.
#[derive(Default)]
pub(super) struct UpgradeState {
    dialog: Option<UpgradeDialog>,
    /// The replacement is being joined.
    joining: bool,
}

impl UpgradeState {
    /// Whether the dialog is open, which Escape closes first.
    pub(super) fn is_open(&self) -> bool {
        self.dialog.is_some()
    }

    pub(super) fn close_dialog(&mut self) {
        self.dialog = None;
    }
}

struct UpgradeDialog {
    /// `None` while the server is asked.
    versions: Option<Vec<String>>,
    version: Option<String>,
    busy: bool,
    error: Option<SharedString>,
}

impl RoomSettingsDialog {
    /// The row: the version, and what can be done about it.
    pub(super) fn upgrade_row(
        &self,
        settings: &RoomSettings,
        is_space: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if let Some(tombstone) = &settings.tombstone {
            let replacement = tombstone.replacement_room_id.clone();
            let label = match &replacement {
                Some(id) if self.is_joined(id, cx) => open_label(is_space),
                _ => join_label(is_space),
            };
            let control = replacement.map(|replacement| {
                let current = settings.room_id.clone();
                if self.upgrade.joining {
                    kit::disabled_button(
                        cx,
                        "room-upgrade-open",
                        diddy_i18n::t!("Joining…"),
                        Tone::Secondary,
                    )
                    .into_any_element()
                } else {
                    kit::button(
                        cx,
                        "room-upgrade-open",
                        label,
                        Tone::Primary,
                        cx.listener(move |this, _, _, cx| {
                            this.open_replacement(current.clone(), replacement.clone(), cx)
                        }),
                    )
                    .into_any_element()
                }
            });
            return kit::row(
                cx,
                row_title(is_space),
                Some(replaced_text(tombstone.body.as_deref(), is_space).into()),
                control,
            );
        }

        let denial = settings.access.denial(RoomSetting::Upgrade);
        let description = match denial {
            Some(reason) => format!(
                "{} {reason}",
                current_version_text(settings.room_version.as_deref())
            ),
            None => current_version_text(settings.room_version.as_deref()),
        };
        let control = if denial.is_some() || self.busy.is_some() {
            kit::disabled_button(
                cx,
                "room-upgrade",
                diddy_i18n::t!("Upgrade"),
                Tone::Secondary,
            )
            .into_any_element()
        } else {
            kit::button(
                cx,
                "room-upgrade",
                diddy_i18n::t!("Upgrade"),
                Tone::Secondary,
                cx.listener(|this, _, _, cx| this.open_upgrade(cx)),
            )
            .into_any_element()
        };
        kit::row(
            cx,
            row_title(is_space),
            Some(description.into()),
            Some(control),
        )
    }

    /// Whether the user is in a room or space.
    fn is_joined(&self, room_id: &str, cx: &Context<Self>) -> bool {
        let state = self.state.read(cx);
        state.rooms.iter().any(|room| room.id == room_id)
            || state.spaces.iter().any(|space| space.id == room_id)
    }

    /// Goes to the room that replaced this one, joining it first if need be.
    fn open_replacement(&mut self, current: String, replacement: String, cx: &mut Context<Self>) {
        if self.is_joined(&replacement, cx) {
            self.state
                .update(cx, |state, cx| state.reveal_room(replacement, cx));
            self.close(cx);
            return;
        }
        if self.upgrade.joining {
            return;
        }
        self.upgrade.joining = true;
        self.error = None;
        let ticket = self.state.update(cx, |state, _| state.ask_for_room());
        let request = self.state.read(cx).core().join_room_at(RoomAddress {
            target: replacement.clone(),
            via: via_servers(&current, &replacement),
        });
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| {
                this.upgrade.joining = false;
                match result {
                    Ok(room_id) => {
                        this.state
                            .update(cx, |state, cx| state.reveal_asked_room(ticket, room_id, cx));
                        this.close(cx);
                    }
                    Err(err) => {
                        tracing::warn!("joining the replacement failed: {err:#}");
                        this.error = Some(format!("{err:#}").into());
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Opens the dialog and asks the server which versions it offers.
    fn open_upgrade(&mut self, cx: &mut Context<Self>) {
        self.upgrade.dialog = Some(UpgradeDialog {
            versions: None,
            version: None,
            busy: false,
            error: None,
        });
        let request = self.state.read(cx).core().room_versions();
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| {
                let Some(dialog) = &mut this.upgrade.dialog else {
                    return;
                };
                match result {
                    Ok(versions) => {
                        dialog.version = default_version(&versions);
                        dialog.versions = Some(version_options(&versions));
                    }
                    Err(err) => {
                        tracing::warn!("asking for the room versions failed: {err:#}");
                        // Without an answer the room's own version is all
                        // there is to offer.
                        dialog.versions = Some(Vec::new());
                        dialog.error = Some(format!("{err:#}").into());
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn upgrade_to(&mut self, cx: &mut Context<Self>) {
        let Some(dialog) = &mut self.upgrade.dialog else {
            return;
        };
        let Some(version) = dialog.version.clone() else {
            return;
        };
        if dialog.busy {
            return;
        }
        dialog.busy = true;
        dialog.error = None;
        let is_space = self.is_space(cx);
        let ticket = self.state.update(cx, |state, _| state.ask_for_room());
        let request = self
            .state
            .read(cx)
            .core()
            .upgrade_room(self.room_id.clone(), version);
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(new) => {
                        this.upgrade.close_dialog();
                        this.state.update(cx, |state, cx| {
                            state.reveal_asked_room(ticket, new.room_id, cx);
                            if let Some(error) = new.space_error {
                                let title = upgraded_title(is_space).to_owned();
                                state.show_notice("upgraded", title, error, cx);
                            }
                        });
                        this.close(cx);
                    }
                    Err(err) => {
                        if let Some(dialog) = &mut this.upgrade.dialog {
                            dialog.busy = false;
                            dialog.error = Some(format!("{err:#}").into());
                        }
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// The version picker and the last question, over the sheet.
    pub(super) fn upgrade_dialog(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let dialog = self.upgrade.dialog.as_ref()?;
        let is_space = self.is_space(cx);
        let theme = cx.theme().clone();

        let body: AnyElement = match &dialog.versions {
            None => h_flex()
                .py(px(12.))
                .justify_center()
                .child(Spinner::new())
                .into_any_element(),
            Some(versions) => {
                let chips = versions.iter().map(|option| {
                    let tone = if dialog.version.as_ref() == Some(option) {
                        Tone::Primary
                    } else {
                        Tone::Secondary
                    };
                    let chosen = option.clone();
                    kit::button(
                        cx,
                        SharedString::from(format!("room-upgrade-version-{option}")),
                        option.clone(),
                        tone,
                        cx.listener(move |this, _, _, cx| {
                            if let Some(dialog) = &mut this.upgrade.dialog
                                && !dialog.busy
                            {
                                dialog.version = Some(chosen.clone());
                                cx.notify();
                            }
                        }),
                    )
                });
                let question = dialog
                    .version
                    .as_deref()
                    .map(|version| confirm_title(version, is_space));
                v_flex()
                    .gap(px(12.))
                    .child(
                        div()
                            .text_size(fs(13.))
                            .text_color(theme.danger)
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(diddy_i18n::text(IRREVERSIBLE)),
                    )
                    .child(
                        v_flex()
                            .gap(px(6.))
                            .child(
                                div()
                                    .text_size(fs(12.))
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .child(diddy_i18n::t!("Room version")),
                            )
                            .child(h_flex().flex_wrap().gap(px(8.)).children(chips)),
                    )
                    .children(question.map(|question| {
                        v_flex()
                            .gap(px(4.))
                            .child(
                                div()
                                    .text_size(fs(13.))
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .child(question),
                            )
                            .child(
                                div()
                                    .text_size(fs(13.))
                                    .text_color(theme.muted_foreground)
                                    .child(confirm_text(is_space)),
                            )
                    }))
                    .into_any_element()
            }
        };

        let cancel = kit::button(
            cx,
            "room-upgrade-cancel",
            diddy_i18n::t!("Cancel"),
            Tone::Quiet,
            cx.listener(|this, _, _, cx| {
                this.upgrade.close_dialog();
                cx.notify();
            }),
        );
        let can_upgrade = dialog.version.is_some() && !dialog.busy;
        let label = if dialog.busy {
            diddy_i18n::t!("Upgrading…")
        } else {
            row_title(is_space)
        };
        let confirm = if can_upgrade {
            kit::button(
                cx,
                "room-upgrade-confirm",
                label,
                Tone::Critical,
                cx.listener(|this, _, _, cx| this.upgrade_to(cx)),
            )
        } else {
            kit::disabled_button(cx, "room-upgrade-confirm", label, Tone::Critical)
        };
        Some(
            Modal::new("room-upgrade-dialog", dialog_title(is_space))
                .width(px(440.))
                .on_escape(cx.listener(|this, _, _, cx| {
                    this.upgrade.close_dialog();
                    cx.notify();
                }))
                .child(body)
                .error(dialog.error.clone())
                .footer(cancel)
                .footer(confirm)
                .into_any_element(),
        )
    }
}

/// The versions on offer, for the tests of the model.
#[allow(dead_code)]
fn offered(versions: &RoomVersions) -> Vec<String> {
    version_options(versions)
}
