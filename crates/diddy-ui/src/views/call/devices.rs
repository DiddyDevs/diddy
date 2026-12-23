//! The device lists behind the chevrons of the call bar: one menu per kind
//! (microphone, speakers, camera), a check on the one in use.

use diddy_core::settings::CallDeviceKind;
use diddy_core::{CAMERA_CAPTURE_AVAILABLE, MediaDevice};
use gpui::prelude::*;
use gpui::{Context, SharedString, div, px};

use super::widgets::menu_row;
use crate::components::{Spinner, h_flex, v_flex};
use crate::settings as prefs;
use crate::state::AppState;
use crate::theme::{ActiveTheme as _, font_size, fs};

pub struct DeviceMenu {
    kind: CallDeviceKind,
    devices: Option<Result<Vec<MediaDevice>, String>>,
    switching: bool,
    error: Option<String>,
}

impl DeviceMenu {
    pub fn new(kind: CallDeviceKind, cx: &mut Context<Self>) -> Self {
        cx.observe(&prefs::store(cx), |_, _, cx| cx.notify())
            .detach();
        let mut menu = Self {
            kind,
            devices: None,
            switching: false,
            error: None,
        };
        menu.load(cx);
        menu
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        let kind = self.kind;
        let core = AppState::global(cx).read(cx).core().clone();
        let list = match kind {
            CallDeviceKind::Camera => core.call_camera_devices(),
            _ => {
                let audio = core.call_audio_devices();
                Box::pin(async move {
                    audio.await.map(|devices| {
                        if kind == CallDeviceKind::Microphone {
                            devices.inputs
                        } else {
                            devices.outputs
                        }
                    })
                })
            }
        };
        cx.spawn(async move |this, cx| {
            let result = list
                .await
                .map_err(|error| crate::call_state::error_text(&error));
            let _ = this.update(cx, |this, cx| {
                this.devices = Some(result);
                cx.notify();
            });
        })
        .detach();
    }

    fn select(&mut self, id: Option<String>, cx: &mut Context<Self>) {
        let kind = self.kind;
        if self.switching || prefs::get(cx).call_devices.device(kind) == id.as_deref() {
            return;
        }
        let switching = AppState::global(cx)
            .read(cx)
            .core()
            .set_call_device(kind, id.clone());
        self.switching = true;
        self.error = None;
        cx.spawn(async move |this, cx| {
            let result = switching.await;
            if result.is_ok() {
                cx.update(|cx| {
                    prefs::edit(cx, |settings| settings.call_devices.set_device(kind, id));
                    crate::audio::device_changed(kind, cx);
                });
            }
            let _ = this.update(cx, |this, cx| {
                this.switching = false;
                this.error = result
                    .err()
                    .map(|error| crate::call_state::error_text(&error));
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn title(&self) -> &'static str {
        match self.kind {
            CallDeviceKind::Microphone => diddy_i18n::t!("Microphone"),
            CallDeviceKind::Speakers => diddy_i18n::t!("Speakers"),
            CallDeviceKind::Camera => diddy_i18n::t!("Camera"),
        }
    }
}

impl Render for DeviceMenu {
    fn render(&mut self, _window: &mut gpui::Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let selected = prefs::get(cx)
            .call_devices
            .device(self.kind)
            .map(str::to_owned);
        let note = |text: SharedString| {
            div()
                .px(px(12.))
                .py(px(6.))
                .text_size(fs(font_size::BODY))
                .text_color(theme.muted_foreground)
                .child(text)
        };
        let default_label = match self.kind {
            CallDeviceKind::Camera => diddy_i18n::t!("Default camera"),
            _ => diddy_i18n::t!("System default"),
        };
        let body = match &self.devices {
            _ if self.kind == CallDeviceKind::Camera && !CAMERA_CAPTURE_AVAILABLE => {
                note(diddy_i18n::t!("Unavailable in this build").into()).into_any_element()
            }
            None => h_flex()
                .p(px(12.))
                .justify_center()
                .child(Spinner::new())
                .into_any_element(),
            Some(Err(error)) => note(error.clone().into()).into_any_element(),
            Some(Ok(devices)) => {
                let known = selected
                    .as_deref()
                    .is_some_and(|id| devices.iter().any(|device| device.id == id));
                // A stored device that is not plugged in behaves like the default.
                let effective = if known { selected.clone() } else { None };
                let mut rows = vec![(None, default_label.to_owned())];
                rows.extend(
                    devices
                        .iter()
                        .map(|device| (Some(device.id.clone()), device.name.clone())),
                );
                v_flex()
                    .gap(px(2.))
                    .children(rows.into_iter().enumerate().map(|(ix, (id, label))| {
                        let checked = effective == id;
                        menu_row(("device", ix), None, label, checked, false, cx).on_click(
                            cx.listener(move |this, _, _, cx| this.select(id.clone(), cx)),
                        )
                    }))
                    .when(devices.is_empty(), |el| {
                        el.child(note(diddy_i18n::t!("No devices detected.").into()))
                    })
                    .into_any_element()
            }
        };
        v_flex()
            .gap(px(4.))
            .child(
                div()
                    .px(px(12.))
                    .pt(px(4.))
                    .text_size(fs(font_size::BODY))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(self.title()),
            )
            .child(body)
            .children(self.error.clone().map(|error| {
                div()
                    .px(px(12.))
                    .text_size(fs(font_size::CAPTION))
                    .text_color(theme.danger)
                    .child(error)
            }))
    }
}
