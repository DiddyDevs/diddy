//! Shared device controls for the user menu and Voice & video settings.

use std::collections::{HashMap, HashSet};

use diddy_core::settings::CallDeviceKind;
use diddy_core::{AudioDevices, CAMERA_CAPTURE_AVAILABLE, MediaDevice};
use gpui::prelude::*;
use gpui::{AnyElement, App, Context, Window, div, px};

use crate::components::{h_flex, v_flex};
use crate::settings as prefs;
use crate::state::AppState;
use crate::theme::{ActiveTheme as _, fs};

const KINDS: [CallDeviceKind; 3] = [
    CallDeviceKind::Microphone,
    CallDeviceKind::Speakers,
    CallDeviceKind::Camera,
];

struct DeviceList<'a> {
    title: &'static str,
    options: Vec<DeviceOption>,
    error: Option<&'a str>,
}

struct Devices {
    audio: Result<AudioDevices, String>,
    cameras: Result<Vec<MediaDevice>, String>,
}

impl Devices {
    fn for_kind(&self, kind: CallDeviceKind) -> Result<&[MediaDevice], &str> {
        match kind {
            CallDeviceKind::Microphone => self.audio.as_ref().map(|audio| audio.inputs.as_slice()),
            CallDeviceKind::Speakers => self.audio.as_ref().map(|audio| audio.outputs.as_slice()),
            CallDeviceKind::Camera => self.cameras.as_ref().map(Vec::as_slice),
        }
        .map_err(String::as_str)
    }
}

#[derive(Default)]
pub(super) struct DevicePicker {
    routes: Option<gpui::Entity<super::call::devices::Routes>>,
    devices: Option<Devices>,
    loading: bool,
    switching: bool,
    error: Option<String>,
    /// Drawn as the user panel's menu of this one kind.
    menu: Option<CallDeviceKind>,
}

impl DevicePicker {
    pub fn for_settings(cx: &mut Context<Self>) -> Self {
        cx.observe(&prefs::store(cx), |_, _, cx| cx.notify())
            .detach();
        Self {
            routes: super::call::devices::routes(cx),
            ..Self::default()
        }
    }

    pub fn for_menu(kind: CallDeviceKind, cx: &mut Context<Self>) -> Self {
        let mut picker = Self {
            menu: Some(kind),
            ..Self::for_settings(cx)
        };
        picker.refresh(cx);
        picker
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.loading {
            return;
        }
        self.loading = true;
        self.error = None;
        let app = AppState::global(cx);
        let core = app.read(cx).core();
        let audio = self.routes.is_none().then(|| core.call_audio_devices());
        let cameras = core.call_camera_devices();
        cx.spawn(async move |this, cx| {
            let audio = match audio {
                Some(list) => list
                    .await
                    .map_err(|error| crate::call_state::error_text(&error)),
                None => Ok(AudioDevices::default()),
            };
            let cameras = cameras
                .await
                .map_err(|error| crate::call_state::error_text(&error));
            let _ = this.update(cx, |this, cx| {
                this.loading = false;
                this.devices = Some(Devices { audio, cameras });
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub fn select(&mut self, kind: CallDeviceKind, id: Option<String>, cx: &mut Context<Self>) {
        if self.switching || prefs::get(cx).call_devices.device(kind) == id.as_deref() {
            cx.notify();
            return;
        }
        let app = AppState::global(cx);
        let switching = app.read(cx).core().set_call_device(kind, id.clone());
        self.switching = true;
        self.error = None;
        cx.spawn(async move |this, cx| {
            let result = switching.await;
            // Keep the accepted selection even if the picker closed mid-switch.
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
}

/// The devices of one kind as a choice.
pub(super) struct DeviceChoice {
    /// The ID, `None` for what the system uses, and the name.
    pub choices: Vec<(Option<String>, String)>,
    pub selected: Option<usize>,
    pub error: Option<String>,
}

impl DevicePicker {
    fn list(&self, kind: CallDeviceKind) -> DeviceList<'_> {
        let title = match kind {
            CallDeviceKind::Microphone => diddy_i18n::t_mark!("Microphone"),
            CallDeviceKind::Speakers => diddy_i18n::t_mark!("Speakers"),
            CallDeviceKind::Camera => diddy_i18n::t_mark!("Camera"),
        };
        let default = match kind {
            CallDeviceKind::Camera => diddy_i18n::t_mark!("Default camera"),
            _ => diddy_i18n::t_mark!("System default"),
        };
        let list = self
            .devices
            .as_ref()
            .map_or(Ok(&[][..]), |devices| devices.for_kind(kind));
        DeviceList {
            title,
            options: device_options(list.unwrap_or_default(), default),
            error: list.err(),
        }
    }

    /// What the settings of a phone offer, which draw it themselves.
    pub fn options(&self, kind: CallDeviceKind, cx: &App) -> DeviceChoice {
        let DeviceList { options, error, .. } = self.list(kind);
        let set = prefs::get(cx).call_devices.device(kind);
        DeviceChoice {
            selected: options
                .iter()
                .position(|option| option.id.as_deref() == set),
            choices: options
                .into_iter()
                .map(|option| (option.id, option.label))
                .collect(),
            error: error.map(str::to_owned).or_else(|| self.error.clone()),
        }
    }

    fn render_settings(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let selected_of = |kind| prefs::get(cx).call_devices.device(kind).map(str::to_owned);
        let blocks = KINDS.into_iter().filter(|kind| self.routes.is_none() || *kind == CallDeviceKind::Camera).enumerate().map(|(group, kind)| {
            let selected = selected_of(kind);
            let DeviceList { title, options, error } = self.list(kind);
            let description = match kind {
                CallDeviceKind::Microphone => {
                    diddy_i18n::t!("Used to pick up your voice in calls. Changing it switches the microphone of a running call too.")
                }
                CallDeviceKind::Speakers => {
                    diddy_i18n::t!("Where you hear the call. Changing it switches the speakers of a running call too.")
                }
                CallDeviceKind::Camera => {
                    diddy_i18n::t!("Used for video in calls. Changing it switches the camera of a running call too.")
                }
            };
            let status = if kind == CallDeviceKind::Camera && !CAMERA_CAPTURE_AVAILABLE {
                Some(diddy_i18n::t!("Unavailable in this build").to_owned())
            } else if self.loading {
                Some(diddy_i18n::t!("Looking for devices…").to_owned())
            } else {
                error.map(|error| diddy_i18n::t!("Could not list devices: {{error}}", error = error))
            };
            let usable = !self.switching && (kind != CallDeviceKind::Camera || CAMERA_CAPTURE_AVAILABLE);
            v_flex()
                .id(("device-block", group))
                .w_full()
                .px(px(16.))
                .py(px(14.))
                .gap(px(12.))
                .when(group > 0, |el| el.border_t_1().border_color(theme.border))
                .child(
                    v_flex()
                        .gap(px(2.))
                        .child(
                            div()
                                .text_size(super::settings::kit::fs(13.))
                                .line_height(super::settings::kit::fs(18.))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .child(diddy_i18n::text(title)),
                        )
                        .child(
                            div()
                                .text_size(super::settings::kit::fs(12.))
                                .line_height(super::settings::kit::fs(16.))
                                .text_color(theme.muted_foreground)
                                .child(description),
                        ),
                )
                .when_some(status, |el, status| {
                    el.child(
                        div()
                            .text_size(super::settings::kit::fs(12.))
                            .text_color(theme.muted_foreground)
                            .child(status),
                    )
                })
                .child(
                    v_flex().gap(px(2.)).children(options.into_iter().enumerate().map(
                        |(index, option)| {
                            let active = option.id == selected;
                            h_flex()
                                .id(("device-choice", group * 100 + index))
                                .h(px(32.))
                                .px(px(12.))
                                .rounded(px(6.))
                                .text_size(super::settings::kit::fs(13.))
                                .when(active, |el| el.bg(theme.list_active))
                                .when(usable, |el| {
                                    el.cursor_pointer()
                                        .hover(|el| el.bg(theme.list_hover))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.select(kind, option.id.clone(), cx)
                                        }))
                                })
                                .child(div().flex_1().min_w_0().truncate().child(option.label.clone()))
                                .when(active, |el| {
                                    el.child(crate::components::icon(
                                        crate::icons::Icon::Check,
                                        px(16.),
                                    ))
                                })
                        },
                    )),
                )
                .into_any_element()
        });
        v_flex()
            .w_full()
            .children(
                self.routes
                    .clone()
                    .map(|routes| div().p(px(12.)).child(routes)),
            )
            .children(blocks)
            .children(self.error.as_ref().map(|error| {
                div()
                    .px(px(16.))
                    .pb(px(12.))
                    .text_size(super::settings::kit::fs(12.))
                    .text_color(theme.danger)
                    .child(error.clone())
            }))
            .into_any_element()
    }
}

impl DevicePicker {
    fn render_menu(&self, kind: CallDeviceKind, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let DeviceList {
            title,
            options,
            error,
        } = self.list(kind);
        let title = menu_title(kind).unwrap_or(title);
        let saved = prefs::get(cx).call_devices.device(kind).map(str::to_owned);
        // A saved device that is not plugged in behaves like the default.
        let effective =
            saved.filter(|id| options.iter().any(|option| option.id.as_ref() == Some(id)));
        let status = if self.loading {
            Some(diddy_i18n::t!("Looking for devices…").to_owned())
        } else if let Some(error) = error {
            Some(diddy_i18n::t!(
                "Could not list devices: {{error}}",
                error = error
            ))
        } else {
            self.error.clone()
        };
        v_flex()
            .id("device-menu")
            .occlude()
            .w(px(280.))
            .p(px(12.))
            .gap(px(8.))
            .rounded(crate::theme::radius::ROW)
            .border_1()
            .border_color(theme.rim)
            .bg(theme.menu)
            .text_color(theme.foreground)
            .shadow(theme.shadow_2())
            .child(
                div()
                    .text_size(fs(crate::theme::font_size::BODY))
                    .line_height(fs(18.))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(diddy_i18n::text(title)),
            )
            .child(
                v_flex()
                    .id("device-menu-list")
                    .max_h(px(220.))
                    .overflow_y_scroll()
                    .gap(px(4.))
                    .children(options.into_iter().enumerate().map(|(index, option)| {
                        let active = option.id == effective;
                        h_flex()
                            .id(("device-menu-option", index))
                            .h(px(32.))
                            .flex_none()
                            .px(px(8.))
                            .gap(px(8.))
                            .rounded(crate::theme::radius::CONTROL)
                            .text_size(fs(crate::theme::font_size::BODY))
                            .when(!self.switching, |el| {
                                el.cursor_pointer()
                                    .hover(|el| el.bg(theme.list_hover))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.select(kind, option.id.clone(), cx)
                                    }))
                            })
                            .child(div().flex_1().min_w_0().truncate().child(option.label))
                            .when(active, |el| {
                                el.child(crate::components::icon(
                                    crate::icons::Icon::Check,
                                    px(16.),
                                ))
                            })
                    })),
            )
            .children(status.map(|status| {
                div()
                    .text_size(fs(crate::theme::font_size::CAPTION))
                    .text_color(theme.muted_foreground)
                    .child(status)
            }))
            .into_any_element()
    }
}

/// The title of the user panel's device menu of `kind`; cameras have none.
pub(super) fn menu_title(kind: CallDeviceKind) -> Option<&'static str> {
    match kind {
        CallDeviceKind::Microphone => Some(diddy_i18n::t!("Input device")),
        CallDeviceKind::Speakers => Some(diddy_i18n::t!("Output device")),
        CallDeviceKind::Camera => None,
    }
}

impl Render for DevicePicker {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(kind) = self.menu {
            if kind != CallDeviceKind::Camera
                && let Some(routes) = &self.routes
            {
                return v_flex()
                    .w(px(300.))
                    .max_h(px(420.))
                    .id("audio-routes")
                    .overflow_y_scroll()
                    .bg(cx.theme().menu)
                    .p(px(8.))
                    .child(routes.clone())
                    .into_any_element();
            }
            return self.render_menu(kind, cx);
        }
        self.render_settings(cx)
    }
}

struct DeviceOption {
    id: Option<String>,
    label: String,
}

fn device_options(devices: &[MediaDevice], default_label: &str) -> Vec<DeviceOption> {
    let mut ids = HashSet::new();
    let mut names = HashMap::from([(default_label, 1)]);
    let mut options = vec![DeviceOption {
        id: None,
        label: diddy_i18n::text(default_label).to_owned(),
    }];
    options.extend(
        devices
            .iter()
            .filter(|device| ids.insert(&device.id))
            .map(|device| {
                let count = names.entry(&device.name).or_insert(0);
                *count += 1;
                let label = if *count > 1 {
                    format!("{} ({count})", device.name)
                } else {
                    device.name.clone()
                };
                DeviceOption {
                    id: Some(device.id.clone()),
                    label,
                }
            }),
    );
    options
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merges_the_default_with_unique_devices_in_system_order() {
        let devices = [
            MediaDevice {
                id: "normal".into(),
                name: "USB microphone".into(),
            },
            MediaDevice {
                id: "normal".into(),
                name: "Duplicate".into(),
            },
            MediaDevice {
                id: "other".into(),
                name: "USB microphone".into(),
            },
        ];
        let options = device_options(&devices, "System default");
        let ids: Vec<_> = options.iter().map(|option| option.id.as_deref()).collect();
        assert_eq!(ids, [None, Some("normal"), Some("other")]);
        let labels: Vec<_> = options.iter().map(|option| option.label.as_str()).collect();
        assert_eq!(
            labels,
            ["System default", "USB microphone", "USB microphone (2)"]
        );
    }
}
