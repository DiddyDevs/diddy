//! Shared device controls for the call panel and Voice & video settings.

use std::collections::{HashMap, HashSet};

use diddy_core::settings::CallDeviceKind;
use diddy_core::{AudioDevices, CAMERA_CAPTURE_AVAILABLE, MediaDevice};
use gpui::prelude::*;
use gpui::{AnyElement, App, Context, Window, div, px};

use crate::components::{Button, h_flex, v_flex};
use crate::settings as prefs;
use crate::state::AppState;
use crate::theme::{ActiveTheme as _, fs};

const KINDS: [(CallDeviceKind, &str, &str); 3] = [
    (
        CallDeviceKind::Microphone,
        diddy_i18n::t_mark!("Microphone"),
        diddy_i18n::t_mark!("System default"),
    ),
    (
        CallDeviceKind::Speakers,
        diddy_i18n::t_mark!("Speakers"),
        diddy_i18n::t_mark!("System default"),
    ),
    (
        CallDeviceKind::Camera,
        diddy_i18n::t_mark!("Camera"),
        diddy_i18n::t_mark!("Default camera"),
    ),
];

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
    devices: Option<Devices>,
    expanded: Option<CallDeviceKind>,
    loading: bool,
    switching: bool,
    error: Option<String>,
    /// Drawn as rows of the settings card instead of the call panel's list.
    in_settings: bool,
    /// Drawn as the user panel's menu of this one kind.
    menu: Option<CallDeviceKind>,
}

impl DevicePicker {
    pub fn new(cx: &mut Context<Self>) -> Self {
        cx.observe(&prefs::store(cx), |_, _, cx| cx.notify())
            .detach();
        Self::default()
    }

    /// A picker drawn as rows of a settings card.
    pub fn for_settings(cx: &mut Context<Self>) -> Self {
        Self {
            in_settings: true,
            ..Self::new(cx)
        }
    }

    pub fn for_menu(kind: CallDeviceKind, cx: &mut Context<Self>) -> Self {
        let mut picker = Self {
            menu: Some(kind),
            ..Self::new(cx)
        };
        picker.refresh(cx);
        picker
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.loading {
            return;
        }
        self.loading = true;
        self.expanded = None;
        self.error = None;
        let app = AppState::global(cx);
        let core = app.read(cx).core();
        let audio = core.call_audio_devices();
        let cameras = core.call_camera_devices();
        cx.spawn(async move |this, cx| {
            let audio = audio
                .await
                .map_err(|error| crate::call_state::error_text(&error));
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
        self.expanded = None;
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

    fn row(
        &self,
        group: usize,
        kind: CallDeviceKind,
        title: &'static str,
        default_label: &str,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme().clone();
        let settings = prefs::current(cx);
        let selected = settings.call_devices.device(kind);
        let list = self.devices.as_ref().map(|devices| devices.for_kind(kind));
        let available = list
            .as_ref()
            .and_then(|list| list.as_ref().ok())
            .copied()
            .unwrap_or(&[]);
        let options = device_options(available, default_label);
        let status = if kind == CallDeviceKind::Camera && !CAMERA_CAPTURE_AVAILABLE {
            diddy_i18n::t!("Unavailable in this build")
        } else if self.loading {
            diddy_i18n::t!("Looking for devices…")
        } else if matches!(list, Some(Err(_))) {
            diddy_i18n::t!("Could not list devices")
        } else {
            selected_label(&options, selected)
        };
        let expanded = self.expanded == Some(kind);
        v_flex()
            .id(("device-group", group))
            .child(
                h_flex()
                    .id("device-select")
                    .min_h(px(34.))
                    .gap_3()
                    .px_2()
                    .rounded_md()
                    .when(
                        !self.loading
                            && !self.switching
                            && (kind != CallDeviceKind::Camera || CAMERA_CAPTURE_AVAILABLE),
                        |row| {
                            row.cursor_pointer()
                                .hover(|row| row.bg(theme.list_hover))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.expanded = if expanded { None } else { Some(kind) };
                                    cx.notify();
                                }))
                        },
                    )
                    .child(div().text_sm().child(diddy_i18n::text(title)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_right()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .truncate()
                            .child(status.to_owned()),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(if expanded { "▴" } else { "▾" }),
                    ),
            )
            .when(expanded, |row| {
                row.child(
                    v_flex()
                        .id("device-options")
                        .max_h(px(150.))
                        .overflow_y_scroll()
                        .rounded_md()
                        .border_1()
                        .border_color(theme.border)
                        .children(options.into_iter().enumerate().map(|(index, option)| {
                            let active = option.id.as_deref() == selected;
                            div()
                                .id(("device-option", index))
                                .px_2()
                                .py_1()
                                .text_sm()
                                .truncate()
                                .cursor_pointer()
                                .when(active, |row| row.bg(theme.list_active))
                                .hover(|row| row.bg(theme.list_hover))
                                .child(if active {
                                    format!("✓ {}", option.label)
                                } else {
                                    option.label
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.select(kind, option.id.clone(), cx)
                                }))
                        }))
                        .when(available.is_empty(), |options| {
                            options.child(
                                div()
                                    .px_2()
                                    .py_1()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(match list {
                                        Some(Err(error)) => error.to_owned(),
                                        _ => diddy_i18n::t!("No devices detected.").to_owned(),
                                    }),
                            )
                        }),
                )
            })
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
    /// What the settings of a phone offer, which draw it themselves.
    pub fn options(&self, kind: CallDeviceKind, cx: &App) -> DeviceChoice {
        let default = KINDS
            .iter()
            .find(|(of, _, _)| *of == kind)
            .map_or("", |(_, _, default)| default);
        let list = self.devices.as_ref().map(|devices| devices.for_kind(kind));
        let available = match list {
            Some(Ok(devices)) => devices,
            _ => &[],
        };
        let options = device_options(available, default);
        let set = prefs::get(cx).call_devices.device(kind);
        DeviceChoice {
            selected: options
                .iter()
                .position(|option| option.id.as_deref() == set),
            choices: options
                .into_iter()
                .map(|option| (option.id, option.label))
                .collect(),
            error: match list {
                Some(Err(error)) => Some(error.to_owned()),
                _ => self.error.clone(),
            },
        }
    }

    fn render_settings(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let selected_of = |kind| prefs::get(cx).call_devices.device(kind).map(str::to_owned);
        let blocks = KINDS.into_iter().enumerate().map(|(group, (kind, title, default))| {
            let selected = selected_of(kind);
            let list = self.devices.as_ref().map(|devices| devices.for_kind(kind));
            let available = list
                .as_ref()
                .and_then(|list| list.as_ref().ok())
                .copied()
                .unwrap_or(&[]);
            let options = device_options(available, default);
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
            } else if let Some(Err(error)) = list {
                Some(diddy_i18n::t!(
"Could not list devices: {{error}}",
                error = error
            ))
            } else {
                None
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
        let (_, title, default) = KINDS
            .into_iter()
            .find(|(of, _, _)| *of == kind)
            .unwrap_or(KINDS[0]);
        let title = menu_title(kind).unwrap_or(title);
        let list = self.devices.as_ref().map(|devices| devices.for_kind(kind));
        let available = list
            .as_ref()
            .and_then(|list| list.as_ref().ok())
            .copied()
            .unwrap_or(&[]);
        let options = device_options(available, default);
        let saved = prefs::get(cx).call_devices.device(kind).map(str::to_owned);
        // A saved device that is not plugged in behaves like the default.
        let effective = saved.filter(|id| available.iter().any(|device| &device.id == id));
        let status = if self.loading {
            Some(diddy_i18n::t!("Looking for devices…").to_owned())
        } else if let Some(Err(error)) = list {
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
            return self.render_menu(kind, cx);
        }
        if self.in_settings {
            return self.render_settings(cx);
        }
        let theme = cx.theme().clone();
        v_flex()
            .gap_1()
            .children(
                KINDS
                    .into_iter()
                    .enumerate()
                    .map(|(i, (kind, title, default))| self.row(i, kind, title, default, cx)),
            )
            .children(self.error.as_ref().map(|error| {
                div()
                    .px_2()
                    .text_xs()
                    .text_color(theme.danger)
                    .child(error.clone())
            }))
            .child(
                h_flex().justify_end().child(
                    Button::new("refresh-devices", diddy_i18n::t!("Refresh devices"))
                        .loading(self.loading)
                        .disabled(self.switching)
                        .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
                ),
            )
            .into_any_element()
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

fn selected_label<'a>(options: &'a [DeviceOption], selected: Option<&str>) -> &'a str {
    options
        .iter()
        .find(|option| option.id.as_deref() == selected)
        .map_or(diddy_i18n::t!("Saved device unavailable"), |option| {
            option.label.as_str()
        })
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
        assert_eq!(selected_label(&options, None), "System default");
        assert_eq!(selected_label(&options, Some("normal")), "USB microphone");
        assert_eq!(
            selected_label(&options, Some("other")),
            "USB microphone (2)"
        );
        assert_eq!(
            selected_label(&options, Some("gone")),
            "Saved device unavailable"
        );
    }
}
