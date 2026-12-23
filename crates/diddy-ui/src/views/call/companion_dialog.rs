//! "Phone as camera & mic" (#90) in three steps, as in the previous client:
//! pick the phone and what it sends, confirm on the phone, connected with its
//! switches.

use std::time::{SystemTime, UNIX_EPOCH};

use diddy_core::companion::{CompanionDevice, CompanionMedia, CompanionPhase, CompanionView};
use gpui::prelude::*;
use gpui::{
    AnyElement, App, Context, Entity, EventEmitter, FontWeight, SharedString, Window, div, px,
};

use crate::companion_model::{Part, SUGGESTED, outcome, seen_label};
use crate::components::{Button, Modal, Spinner, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::settings;
use crate::state::AppState;
use crate::theme::{ActiveTheme as _, font_size, fs, radius};
use crate::views::settings::kit;

/// The dialog has nothing more to do.
pub struct CompanionDialogClosed;

pub struct CompanionDialog {
    state: Entity<AppState>,
    /// The devices that can be asked; `None` while they load.
    devices: Option<Vec<CompanionDevice>>,
    /// The device to ask, or all of them.
    chosen: Option<String>,
    wanted: CompanionMedia,
    asking: bool,
    error: Option<SharedString>,
}

impl EventEmitter<CompanionDialogClosed> for CompanionDialog {}

fn part_icon(part: Part) -> Icon {
    match part {
        Part::Camera => Icon::VideoCamera,
        Part::Microphone => Icon::Mic,
        Part::Screen => Icon::ScreenShare,
    }
}

/// A choice: a radio button or a checkbox, an icon and two lines.
fn choice(
    id: impl Into<gpui::ElementId>,
    on: bool,
    round: bool,
    glyph: Option<Icon>,
    title: SharedString,
    hint: SharedString,
    cx: &App,
) -> gpui::Stateful<gpui::Div> {
    let theme = cx.theme();
    let mark = div()
        .flex_none()
        .size(px(18.))
        .flex()
        .items_center()
        .justify_center()
        .border(px(1.5))
        .border_color(if on {
            theme.primary
        } else {
            theme.input_border
        })
        .map(|el| {
            if round {
                el.rounded_full()
            } else {
                el.rounded(px(5.))
            }
        })
        .when(on, |el| {
            el.bg(theme.primary)
                .child(icon(Icon::Check, px(12.)).color(theme.primary_foreground))
        });
    h_flex()
        .id(id)
        .w_full()
        .gap(px(12.))
        .px(px(10.))
        .py(px(8.))
        .rounded(radius::ROW)
        .cursor_pointer()
        .hover(|el| el.bg(theme.list_hover))
        .child(mark)
        .children(glyph.map(|glyph| icon(glyph, px(18.))))
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .child(div().text_size(fs(font_size::BODY)).child(title))
                .child(
                    div()
                        .text_size(fs(font_size::CAPTION))
                        .text_color(theme.muted_foreground)
                        .child(hint),
                ),
        )
}

impl CompanionDialog {
    pub fn new(state: Entity<AppState>, cx: &mut Context<Self>) -> Self {
        cx.observe(&state, |_, _, cx| cx.notify()).detach();
        let devices = state.read(cx).core().companion_devices();
        cx.spawn(async move |this, cx| {
            let found = devices.await;
            this.update(cx, |this, cx| {
                match found {
                    Ok(devices) => this.devices = Some(devices),
                    Err(err) => {
                        this.devices = Some(Vec::new());
                        this.error = Some(crate::call_state::error_text(&err).into());
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        Self {
            state,
            devices: None,
            chosen: settings::get(cx).call_companion_device.clone(),
            wanted: SUGGESTED,
            asking: false,
            error: None,
        }
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        cx.emit(CompanionDialogClosed);
    }

    /// The chosen device, if it is still there.
    fn chosen_device(&self) -> Option<&CompanionDevice> {
        let chosen = self.chosen.as_deref()?;
        self.devices
            .iter()
            .flatten()
            .find(|device| device.device_id == chosen)
    }

    fn ask(&mut self, cx: &mut Context<Self>) {
        if self.asking {
            return;
        }
        self.asking = true;
        self.error = None;
        let chosen = self.chosen_device().map(|device| device.device_id.clone());
        settings::edit(cx, |settings| {
            settings.call_companion_device.clone_from(&chosen);
        });
        let request = self
            .state
            .read(cx)
            .core()
            .ask_companion(chosen, self.wanted);
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| {
                this.asking = false;
                this.error = result
                    .err()
                    .map(|err| crate::call_state::error_text(&err).into());
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn end(&self, cx: &mut Context<Self>) {
        self.state.read(cx).core().end_companion();
    }

    /// A line with an icon that explains something.
    fn fact(&self, glyph: Icon, text: &'static str, cx: &Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        h_flex()
            .items_start()
            .gap(px(8.))
            .text_size(fs(font_size::CAPTION))
            .text_color(theme.muted_foreground)
            .child(icon(glyph, px(16.)))
            .child(div().flex_1().min_w_0().child(text))
    }

    fn device_list(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(devices) = &self.devices else {
            return Spinner::new().into_any_element();
        };
        if devices.is_empty() {
            return div()
                .text_size(fs(font_size::CAPTION))
                .text_color(cx.theme().muted_foreground)
                .child(diddy_i18n::t!(
                    "No other device of yours was found. Sign in to Diddy on your phone first."
                ))
                .into_any_element();
        }
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |time| time.as_millis() as u64);
        let chosen = self.chosen_device().map(|device| &device.device_id);
        let all = choice(
            "companion-any",
            chosen.is_none(),
            true,
            None,
            diddy_i18n::t!("All my devices").into(),
            diddy_i18n::t!("Every device of yours is asked; the first phone that joins takes it.")
                .into(),
            cx,
        )
        .on_click(cx.listener(|this, _, _, cx| {
            this.chosen = None;
            cx.notify();
        }));
        let rows = devices.iter().enumerate().map(|(index, device)| {
            let id = device.device_id.clone();
            let seen = seen_label(device.last_seen_ts, now);
            choice(
                ("companion-device", index),
                chosen == Some(&device.device_id),
                true,
                Some(Icon::Phone),
                device.name.clone().into(),
                format!("{seen} · {id}").into(),
                cx,
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.chosen = Some(id.clone());
                cx.notify();
            }))
        });
        v_flex()
            .id("companion-devices")
            .max_h(px(220.))
            .overflow_y_scroll()
            .child(all)
            .children(rows.collect::<Vec<_>>())
            .into_any_element()
    }

    fn choosing(&self, last: Option<&CompanionView>, cx: &mut Context<Self>) -> AnyElement {
        let parts = Part::ALL.map(|part| {
            choice(
                ("companion-part", part as usize),
                part.of(self.wanted),
                false,
                Some(part_icon(part)),
                part.label().into(),
                part.hint().into(),
                cx,
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.wanted = part.toggled(this.wanted);
                cx.notify();
            }))
        });
        let theme = cx.theme().clone();
        v_flex()
            .gap(px(12.))
            .child(
                div()
                    .text_color(theme.muted_foreground)
                    .child(diddy_i18n::t!(
                        "Your phone joins this call as a second device of yours and sends what you pick here. Needs the Diddy app on the phone (iPhone or Android), signed in to this account."
                    )),
            )
            .child(
                div()
                    .text_size(fs(font_size::CAPTION))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(diddy_i18n::t!("Which phone")),
            )
            .child(self.device_list(cx))
            .child(v_flex().children(parts))
            .child(self.fact(
                Icon::Headphone,
                diddy_i18n::t!("The call sound keeps playing here, not on the phone."),
                cx,
            ))
            .child(self.fact(
                Icon::MicMute,
                diddy_i18n::t!(
                    "This computer's microphone and camera go off while the phone sends them."
                ),
                cx,
            ))
            .children(
                last.and_then(|view| outcome(view.phase))
                    .map(|text| div().text_color(theme.danger).child(text)),
            )
            .into_any_element()
    }

    fn waiting(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let title = match self.chosen_device() {
            Some(device) => diddy_i18n::t!("Look at {{phone}}", phone = device.name),
            None => diddy_i18n::t!("Look at your phone").to_owned(),
        };
        v_flex()
            .items_center()
            .text_center()
            .gap(px(12.))
            .py(px(16.))
            .child(icon(Icon::Phone, px(36.)))
            .child(Spinner::new())
            .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
            .child(div().text_color(theme.muted_foreground).child(diddy_i18n::t!(
                "Diddy on your phone asks to join this call. Tap Join there. If Diddy is closed on the phone, open it: the request waits two minutes."
            )))
            .into_any_element()
    }

    fn connected(&self, view: &CompanionView, cx: &mut Context<Self>) -> AnyElement {
        let switches = [Part::Camera, Part::Microphone].map(|part| {
            let core = self.state.read(cx).core().clone();
            h_flex()
                .gap(px(12.))
                .child(icon(part_icon(part), px(18.)))
                .child(div().flex_1().child(part.label()))
                .child(kit::switch(
                    cx,
                    ("companion-switch", part as usize),
                    part.of(view.sends),
                    move |on, _, _| match part {
                        Part::Microphone => core.switch_companion(Some(on), None),
                        _ => core.switch_companion(None, Some(on)),
                    },
                ))
        });
        let camera_paused = view.background && view.sends.camera;
        v_flex()
            .gap(px(12.))
            .child(
                h_flex()
                    .gap(px(8.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(icon(Icon::Check, px(20.)).color(cx.theme().success))
                    .child(diddy_i18n::t!("Your phone is in the call")),
            )
            .children(switches)
            .child(
                h_flex()
                    .gap(px(12.))
                    .child(icon(Icon::ScreenShare, px(18.)))
                    .child(if view.sends.screen {
                        diddy_i18n::t!("Screen: shared")
                    } else {
                        diddy_i18n::t!("Screen: not shared (start it on the phone)")
                    }),
            )
            .child(self.fact(
                Icon::Info,
                diddy_i18n::t!(
                    "The microphone and camera buttons in the call bar now work your phone. This computer's own microphone and camera are off until you disconnect."
                ),
                cx,
            ))
            .child(self.fact(
                Icon::Warning,
                if camera_paused {
                    diddy_i18n::t!(
                        "Diddy is in the background on your phone, so its camera is paused. Open Diddy there."
                    )
                } else {
                    diddy_i18n::t!(
                        "Keep Diddy open on the phone: the camera pauses when you leave the app. The microphone keeps going."
                    )
                },
                cx,
            ))
            .child(self.fact(
                Icon::Phone,
                diddy_i18n::t!(
                    "If the phone leaves the call or loses its connection, this computer takes its own microphone and camera back by itself."
                ),
                cx,
            ))
            .into_any_element()
    }
}

impl Render for CompanionDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let view = self.state.read(cx).calls.companion.clone();
        let modal = Modal::new("companion-dialog", diddy_i18n::t!("Phone as camera & mic"))
            .width(px(460.))
            .on_close(cx.listener(|this, _, _, cx| this.close(cx)));
        let modal = match &view {
            Some(view) if view.phase == CompanionPhase::Waiting => {
                modal.child(self.waiting(cx)).footer(
                    Button::new("companion-cancel", diddy_i18n::t!("Cancel"))
                        .ghost()
                        .on_click(cx.listener(|this, _, _, cx| this.end(cx))),
                )
            }
            Some(view) if view.phase == CompanionPhase::Connected => modal
                .child(self.connected(view, cx))
                .footer(
                    Button::new("companion-disconnect", diddy_i18n::t!("Disconnect Phone"))
                        .danger_soft()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.end(cx);
                            this.close(cx);
                        })),
                )
                .footer(
                    Button::new("companion-done", diddy_i18n::t!("Done"))
                        .primary()
                        .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
                ),
            last => {
                let label = match self.chosen_device() {
                    _ if self.asking => diddy_i18n::t!("Asking…").to_owned(),
                    Some(device) => diddy_i18n::t!("Ask {{phone}}", phone = device.name),
                    None => diddy_i18n::t!("Ask My Phone").to_owned(),
                };
                let nobody = self.devices.as_ref().is_none_or(Vec::is_empty);
                modal
                    .child(self.choosing(last.as_ref(), cx))
                    .footer(
                        Button::new("companion-close", diddy_i18n::t!("Cancel"))
                            .ghost()
                            .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
                    )
                    .footer(
                        Button::new("companion-ask", label)
                            .primary()
                            .disabled(nobody || self.asking || !self.wanted.any())
                            .on_click(cx.listener(|this, _, _, cx| this.ask(cx))),
                    )
            }
        };
        modal.children(
            self.error
                .clone()
                .map(|error| div().text_color(cx.theme().danger).child(error)),
        )
    }
}
