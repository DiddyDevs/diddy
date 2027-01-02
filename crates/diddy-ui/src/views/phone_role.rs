//! This device as the camera and microphone of the user's computer (#90): the question the
//! computer asks, and the screen while the phone works for it.

use std::sync::Arc;

use diddy_core::VideoSource;
use diddy_core::companion::CompanionMedia;
use diddy_core::companion_phone::{ComputerRequest, WorkView};
use gpui::prelude::*;
use gpui::{
    AnyElement, Context, Entity, FontWeight, ObjectFit, RenderImage, SharedString, Window, div, px,
};
use image::{Frame, RgbaImage};

use super::call::tile::asks_for_pictures;
use super::settings::kit;
use crate::call_state::offers_camera_switch;
use crate::components::{Button, Modal, Toggle, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::state::AppState;
use crate::theme::{ActiveTheme as _, font_size, fs, img};

pub struct PhoneRoleSheet {
    state: Entity<AppState>,
    /// What the user lets the phone send, for the question with this id.
    choice: Option<(String, CompanionMedia)>,
    /// The last picture of the own camera.
    picture: Option<Arc<RenderImage>>,
    /// Whether the camera was on when last looked, and how many there were then.
    camera_on: bool,
    cameras: usize,
}

impl PhoneRoleSheet {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let state = AppState::global(cx);
        cx.observe(&state, |this, state, cx| {
            let role = &state.read(cx).calls.phone_role;
            let asked = role.question.as_ref();
            let shown = role.work.is_some() || asked.is_some();
            // A new question starts with what its computer wants.
            if asked.map(|question| &question.id) != this.choice.as_ref().map(|(id, _)| id) {
                this.choice = asked.map(|question| (question.id.clone(), question.wanted));
                cx.notify();
            }
            let calls = &state.read(cx).calls;
            let camera_on = calls.phone_role.work.is_some()
                && calls
                    .session
                    .as_ref()
                    .is_some_and(|session| session.camera_on);
            let came_on = camera_on && !this.camera_on;
            this.camera_on = camera_on;
            if came_on {
                this.count_cameras(cx);
            }
            if shown || this.picture.is_some() {
                cx.notify();
            }
        })
        .detach();
        cx.on_release(|this, cx| {
            if let Some(picture) = this.picture.take() {
                cx.drop_image(picture, None);
            }
        })
        .detach();
        Self {
            state,
            choice: None,
            picture: None,
            camera_on: false,
            cameras: 0,
        }
    }

    fn count_cameras(&self, cx: &mut Context<Self>) {
        let listing = self.state.read(cx).core().call_camera_devices();
        cx.spawn(async move |this, cx| {
            let cameras = listing.await.map_or(0, |cameras| cameras.len());
            this.update(cx, |this, cx| {
                this.cameras = cameras;
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn question(&self, request: &ComputerRequest, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let media = self
            .choice
            .as_ref()
            .map_or(request.wanted, |(_, media)| *media);
        let switch =
            |id: &'static str, glyph: Icon, label: &'static str, on: bool, camera: bool| {
                let this = cx.weak_entity();
                h_flex()
                    .w_full()
                    .min_h(px(52.))
                    .px(px(16.))
                    .gap(px(14.))
                    .child(icon(glyph, px(22.)))
                    .child(div().flex_1().text_size(px(17.)).child(label))
                    .child(Toggle::new(id, label, on).on_change(move |on, _, cx| {
                        this.update(cx, |this, cx| {
                            if let Some((_, media)) = &mut this.choice {
                                if camera {
                                    media.camera = on;
                                } else {
                                    media.microphone = on;
                                }
                                cx.notify();
                            }
                        })
                        .ok();
                    }))
                    .into_any_element()
            };
        let switches = kit::card(
            cx,
            vec![
                switch(
                    "phone-role-camera",
                    Icon::VideoCamera,
                    diddy_i18n::t!("Camera"),
                    media.camera,
                    true,
                ),
                switch(
                    "phone-role-microphone",
                    Icon::Mic,
                    diddy_i18n::t!("Microphone"),
                    media.microphone,
                    false,
                ),
            ],
        );
        let fact = |glyph: Icon, text: &'static str| {
            h_flex()
                .items_start()
                .gap(px(10.))
                .child(icon(glyph, px(18.)).color(theme.primary))
                .child(div().flex_1().min_w_0().child(text))
        };
        let anything = media.camera || media.microphone;
        let text = if request.room_name.is_empty() {
            diddy_i18n::t!("Your computer wants this phone for its call.").to_owned()
        } else {
            diddy_i18n::t!(
                "Your computer wants this phone for its call in {{room}}.",
                room = request.room_name
            )
        };
        let core = self.state.read(cx).core().clone();
        let decline = core.clone();
        let close = core.clone();
        Modal::new("phone-role", diddy_i18n::t!("Camera & Microphone"))
            .on_close(move |_, _, _| close.decline_computer())
            .child(div().text_size(fs(font_size::CALLOUT)).child(text))
            .child(switches)
            .child(
                v_flex()
                    .gap(px(8.))
                    .text_size(fs(font_size::BODY))
                    .text_color(theme.muted_foreground)
                    .child(fact(
                        Icon::VolumeMute,
                        diddy_i18n::t!(
                            "This phone stays silent: you hear the call on your computer."
                        ),
                    ))
                    .child(fact(
                        Icon::Monitor,
                        diddy_i18n::t!("The buttons on your computer control this phone too."),
                    )),
            )
            .footer(
                Button::new("phone-role-decline", diddy_i18n::t!("Not Now"))
                    .secondary()
                    .on_click(move |_, _, _| decline.decline_computer()),
            )
            .footer(
                Button::new("phone-role-join", diddy_i18n::t!("Join"))
                    .primary()
                    .disabled(!anything)
                    .on_click(move |_, _, _| core.accept_computer(media)),
            )
            .into_any_element()
    }

    /// The newest picture of the own camera; `None` while it is off.
    fn camera_picture(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let calls = &self.state.read(cx).calls;
        let slot = calls
            .session
            .as_ref()
            .filter(|session| session.camera_on)
            .and_then(|session| {
                session
                    .video
                    .iter()
                    .find(|video| video.is_local && video.source == VideoSource::Camera)
            })
            .map(|video| video.slot.clone());
        let Some(slot) = slot else {
            if let Some(old) = self.picture.take() {
                let _ = window.drop_image(old);
            }
            return None;
        };
        if let Some(frame) = slot.take_latest()
            && let Some(buffer) = RgbaImage::from_raw(frame.width, frame.height, frame.bgra)
            && let Some(old) = self
                .picture
                .replace(Arc::new(RenderImage::new(vec![Frame::new(buffer)])))
        {
            let _ = window.drop_image(old);
        }
        // The camera brings the next one by itself.
        window.request_animation_frame();
        let picture = self.picture.clone().map(|picture| {
            img(picture)
                .size_full()
                .object_fit(ObjectFit::Cover)
                .rounded(px(28.))
        });
        Some(
            div()
                .size_full()
                .children(picture)
                .child(asks_for_pictures(slot, 1., true))
                .into_any_element(),
        )
    }

    /// Whether the camera this phone really sends can be swapped for another one.
    fn offers_switch(&self, work: &WorkView, cx: &Context<Self>) -> bool {
        let session = self.state.read(cx).calls.session.as_ref();
        let on = session.is_some_and(|s| s.camera_on && s.room_id == work.room_id);
        offers_camera_switch(on, self.cameras)
    }

    fn work(&mut self, work: &WorkView, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let picture = self.camera_picture(window, cx);
        let core = self.state.read(cx).core().clone();
        let (status, dot): (SharedString, _) = if work.waiting {
            (
                diddy_i18n::t!("Waiting for your computer…").into(),
                theme.muted_foreground,
            )
        } else {
            (
                diddy_i18n::t!("Connected to your computer").into(),
                theme.success,
            )
        };
        let button = |glyph: Icon, label: &'static str, on: bool| {
            v_flex()
                .flex_1()
                .items_center()
                .gap(px(8.))
                .when(work.waiting, |el| el.opacity(0.4))
                .child(
                    h_flex()
                        .size(px(72.))
                        .justify_center()
                        .rounded_full()
                        .cursor_pointer()
                        .bg(if on {
                            theme.foreground
                        } else {
                            theme.secondary
                        })
                        .child(icon(glyph, px(30.)).filled(true).color(if on {
                            theme.background
                        } else {
                            theme.foreground
                        })),
                )
                .child(div().text_size(px(13.)).child(label))
        };
        let (camera, microphone) = (work.sends.camera, work.sends.microphone);
        let (switch_camera, switch_microphone, leave) = (core.clone(), core.clone(), core);
        let controls = h_flex()
            .w_full()
            .items_start()
            .child(
                button(
                    if camera {
                        Icon::VideoCamera
                    } else {
                        Icon::VideoCameraMute
                    },
                    diddy_i18n::t!("Camera"),
                    camera,
                )
                .id("phone-role-camera-column")
                .on_click(move |_, _, cx| {
                    AppState::global(cx).update(cx, |state, cx| {
                        state.calls.clear_camera_error();
                        cx.notify();
                    });
                    switch_camera.switch_for_computer(None, Some(!camera));
                }),
            )
            .child(
                button(
                    if microphone { Icon::Mic } else { Icon::MicMute },
                    diddy_i18n::t!("Microphone"),
                    microphone,
                )
                .id("phone-role-microphone-column")
                .on_click(move |_, _, _| {
                    switch_microphone.switch_for_computer(Some(!microphone), None)
                }),
            )
            .child(
                v_flex()
                    .flex_1()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        h_flex()
                            .id("phone-role-leave")
                            .size(px(72.))
                            .justify_center()
                            .rounded_full()
                            .cursor_pointer()
                            .bg(theme.danger)
                            .child(
                                icon(Icon::PhoneDown, px(30.))
                                    .filled(true)
                                    .color(gpui::white()),
                            )
                            .on_click(move |_, _, _| leave.leave_computer()),
                    )
                    .child(div().text_size(px(13.)).child(diddy_i18n::t!("Disconnect"))),
            );
        let stage = div()
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .rounded(px(28.))
            .overflow_hidden()
            .bg(theme.surface_variant)
            .map(|el| match picture {
                Some(picture) => el.child(picture),
                None => el.child(
                    v_flex()
                        .size_full()
                        .items_center()
                        .justify_center()
                        .gap(px(12.))
                        .text_color(theme.muted_foreground)
                        .child(
                            icon(if microphone { Icon::Mic } else { Icon::MicMute }, px(56.))
                                .color(theme.muted_foreground),
                        )
                        .child(if microphone {
                            diddy_i18n::t!("Only the microphone is on")
                        } else {
                            diddy_i18n::t!("Camera and microphone are off")
                        }),
                ),
            })
            .when(!work.waiting && self.offers_switch(work, cx), |stage| {
                stage.child(
                    h_flex()
                        .absolute()
                        .top(px(12.))
                        .right(px(12.))
                        .size(px(44.))
                        .rounded_full()
                        .justify_center()
                        .bg(theme.background)
                        .cursor_pointer()
                        .id("phone-role-switch-camera")
                        .role(gpui::Role::Button)
                        .aria_label(diddy_i18n::t!("Switch camera"))
                        .child(icon(Icon::Reload, px(22.)).color(theme.foreground))
                        .on_click(|_, _, cx| super::call::devices::switch_camera(cx)),
                )
            });
        v_flex()
            .absolute()
            .inset_0()
            .occlude()
            .bg(theme.background)
            .px(px(16.))
            .pt(px(8.))
            .pb(px(16.))
            .gap(px(20.))
            .child(
                v_flex()
                    .items_center()
                    .child(
                        h_flex()
                            .gap(px(8.))
                            .text_size(px(17.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(div().size(px(8.)).rounded_full().bg(dot))
                            .child(status),
                    )
                    .child(
                        div()
                            .max_w_full()
                            .truncate()
                            .text_size(px(13.))
                            .text_color(theme.muted_foreground)
                            .child(work.room_name.clone()),
                    ),
            )
            .when_some(
                self.state.read(cx).calls.work_problem(&work.room_id),
                |el, problem| el.child(div().text_color(theme.danger).child(problem)),
            )
            .child(stage)
            .child(controls)
            .into_any_element()
    }
}

impl Render for PhoneRoleSheet {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let role = self.state.read(cx).calls.phone_role.clone();
        if role.work.is_none()
            && let Some(old) = self.picture.take()
        {
            let _ = window.drop_image(old);
        }
        let work = role.work.map(|work| self.work(&work, window, cx));
        let question = role.question.map(|question| self.question(&question, cx));
        let shown = work.is_some() || question.is_some();
        div()
            .when(shown, |el| {
                el.absolute().inset_0().children(work).children(question)
            })
            .when(!shown, |el| el.absolute().size_0())
    }
}
