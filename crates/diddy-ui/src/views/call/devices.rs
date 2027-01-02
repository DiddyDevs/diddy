//! The device lists behind the chevrons of the call bar: one menu per kind
//! (microphone, speakers, camera), a check on the one in use.

use diddy_core::settings::CallDeviceKind;
use diddy_core::{CAMERA_CAPTURE_AVAILABLE, MediaDevice};
use gpui::prelude::*;
use gpui::{Context, SharedString, div, px};

use super::widgets::{choice_row, popover_title};
use crate::components::{Spinner, h_flex, v_flex};
use crate::settings as prefs;
use crate::state::AppState;
use crate::theme::{ActiveTheme as _, font_size, fs};
use crate::views::settings::controls::slider;

fn select_device(
    kind: CallDeviceKind,
    id: Option<String>,
    cx: &mut gpui::App,
) -> gpui::Task<anyhow::Result<()>> {
    let switching = AppState::global(cx)
        .read(cx)
        .core()
        .set_call_device(kind, id.clone());
    cx.spawn(async move |cx| {
        switching.await?;
        cx.update(|cx| {
            if kind == CallDeviceKind::Camera {
                AppState::global(cx).update(cx, |state, cx| {
                    state.calls.clear_camera_error();
                    cx.notify();
                });
            }
            prefs::edit(cx, |settings| settings.call_devices.set_device(kind, id));
            crate::audio::device_changed(kind, cx);
        });
        Ok(())
    })
}

pub(in crate::views) fn switch_camera(cx: &mut gpui::App) {
    let state = AppState::global(cx);
    let room = super::command_room(state.read(cx));
    let list = state.read(cx).core().call_camera_devices();
    state.update(cx, |state, cx| {
        state.calls.clear_camera_error();
        cx.notify();
    });
    cx.spawn(async move |cx| {
        let result = async {
            let devices = list.await?;
            let switching = cx.update(|cx| {
                if state.read(cx).calls.active_room() != Some(&room) {
                    return None;
                }
                let kind = CallDeviceKind::Camera;
                let id = crate::call_state::next_camera(
                    &devices,
                    prefs::get(cx).call_devices.device(kind),
                )?;
                Some(select_device(kind, Some(id), cx))
            });
            if let Some(switching) = switching {
                switching.await?;
            }
            anyhow::Ok(())
        }
        .await;
        if let Err(error) = result {
            state.update(cx, |state, cx| {
                state
                    .calls
                    .camera_failed(&room, crate::call_state::error_text(&error));
                cx.notify();
            });
        }
    })
    .detach();
}

pub struct DeviceMenu {
    kind: CallDeviceKind,
    routes: Option<gpui::Entity<Routes>>,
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
            routes: (kind != CallDeviceKind::Camera)
                .then(|| routes(cx))
                .flatten(),
            devices: None,
            switching: false,
            error: None,
        };
        if menu.routes.is_none() {
            menu.load(cx);
        }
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
        let switching = select_device(kind, id, cx);
        self.switching = true;
        self.error = None;
        cx.spawn(async move |this, cx| {
            let result = switching.await;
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

    /// None while they are still being listed.
    pub(super) fn device_count(&self) -> usize {
        match &self.devices {
            Some(Ok(devices)) => devices.len(),
            _ => 0,
        }
    }

    fn title(&self) -> &'static str {
        match self.kind {
            CallDeviceKind::Microphone => diddy_i18n::t!("Microphone"),
            CallDeviceKind::Speakers => diddy_i18n::t!("Speakers"),
            CallDeviceKind::Camera => diddy_i18n::t!("Camera"),
        }
    }
}

/// How loud everybody in the call is together. Each person's own volume is in
/// their menu.
fn volume_row(window: &mut gpui::Window, cx: &mut gpui::App) -> gpui::Div {
    let volume = prefs::get(cx).call_volume;
    let border = cx.theme().border;
    v_flex()
        .mt(px(4.))
        .pt(px(8.))
        .px(px(8.))
        .gap(px(4.))
        .border_t_1()
        .border_color(border)
        .child(
            div()
                .text_size(fs(font_size::BODY))
                .child(diddy_i18n::t!("Call volume")),
        )
        .child(slider(
            cx,
            window,
            "call-volume",
            diddy_i18n::t!("Call volume"),
            f32::from(volume),
            (0., 100., 5.),
            format!("{volume}%"),
            None,
            |value, _, cx| prefs::edit(cx, |settings| settings.call_volume = value as u8),
        ))
}

impl Render for DeviceMenu {
    fn render(&mut self, window: &mut gpui::Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(routes) = &self.routes {
            return v_flex().child(routes.clone()).child(volume_row(window, cx));
        }
        let theme = cx.theme().clone();
        let selected = prefs::get(cx)
            .call_devices
            .device(self.kind)
            .map(str::to_owned);
        let note = |text: SharedString| {
            div()
                .px(px(8.))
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
                        choice_row(("device", ix), label, checked, cx).on_click(
                            cx.listener(move |this, _, _, cx| this.select(id.clone(), cx)),
                        )
                    }))
                    .when(devices.is_empty(), |el| {
                        el.child(note(diddy_i18n::t!("No devices detected.").into()))
                    })
                    .into_any_element()
            }
        };
        let volume = (self.kind == CallDeviceKind::Speakers).then(|| volume_row(window, cx));
        v_flex()
            .gap(px(4.))
            .child(popover_title(self.title()))
            .child(body)
            .children(volume)
            .children(self.error.clone().map(|error| {
                div()
                    .px(px(8.))
                    .text_size(fs(font_size::CAPTION))
                    .text_color(theme.danger)
                    .child(error)
            }))
    }
}

/// Both chevrons share the same controls because a change on one side
/// may also change the other. Keep the system picker alive between frames.
pub(in crate::views) struct Routes {
    native: crate::native::Native,
    picker: Option<gpui::NativeView>,
    error: Option<String>,
}

pub(in crate::views) fn routes(cx: &mut gpui::App) -> Option<gpui::Entity<Routes>> {
    let native = crate::native::native(cx)?;
    Some(cx.new(|cx| {
        cx.on_release(move |_, cx| {
            if !crate::phone_alerts::background(cx).sound_in_use {
                (native.finish_audio_selection)();
            }
        })
        .detach();
        Routes {
            native,
            picker: None,
            error: None,
        }
    }))
}

impl Render for Routes {
    fn render(&mut self, window: &mut gpui::Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let note = |text: String| {
            div()
                .px(px(8.))
                .text_size(fs(font_size::CAPTION))
                .text_color(theme.muted_foreground)
                .child(text)
        };
        // On older iOS releases a new input can appear without changing
        // the route. Refresh only while this control is on screen.
        let rows = self.native.audio_rows;
        window.use_keyed_state("available-audio-inputs", cx, |_, cx| {
            cx.spawn(async move |this, cx| {
                let mut last = rows();
                loop {
                    cx.background_executor()
                        .timer(std::time::Duration::from_secs(1))
                        .await;
                    if this
                        .update(cx, |_: &mut (), cx| {
                            let current = rows();
                            if last != current {
                                last = current;
                                cx.notify();
                            }
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            })
            .detach();
        });
        if self.picker.is_none() {
            self.picker = (self.native.route_picker)(window, cx);
        }
        let mut panel = v_flex()
            .gap(px(4.))
            .child(popover_title(diddy_i18n::t!("Microphone")));
        for (index, row) in (self.native.audio_rows)().into_iter().enumerate() {
            if matches!(row.choice, crate::native::AudioChoice::Automatic) {
                panel = panel.child(popover_title(diddy_i18n::t!("Speakers")));
            }
            if matches!(row.choice, crate::native::AudioChoice::External) {
                let output = h_flex()
                    .px(px(8.))
                    .gap(px(8.))
                    .min_h(px(44.))
                    .child(div().flex_1().min_w_0().truncate().child(row.label))
                    .children(row.active.then(|| {
                        crate::components::icon(crate::icons::Icon::Check, px(16.))
                            .color(theme.primary)
                    }))
                    .children(
                        self.picker
                            .clone()
                            .map(|picker| div().size(px(44.)).child(picker)),
                    );
                panel = panel.child(output).children(row.detail.map(note));
                if self.picker.is_none() {
                    panel = panel.child(note("Choose an output in Control Center.".into()));
                }
                continue;
            }
            panel = panel
                .child(
                    choice_row(("audio-route", index), row.label, row.active, cx).on_click(
                        cx.listener(move |this, _, _, cx| {
                            this.error = (this.native.choose_audio)(row.choice.clone()).err();
                            cx.notify();
                        }),
                    ),
                )
                .children(row.detail.map(note));
        }
        panel.children(
            self.error
                .clone()
                .map(|error| note(error).text_color(theme.danger)),
        )
    }
}
