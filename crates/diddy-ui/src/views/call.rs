//! Group calls: the join/leave control in the room header and the call panel
//! with participants, video and the call controls.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use diddy_core::{
    CallParticipant, CallSessionView, CallStatus, FrameSlot, VideoSource, VideoStream,
};
use gpui::prelude::*;
use gpui::{
    App, Entity, FontWeight, ImageSource, ObjectFit, Pixels, Point, RenderImage, SharedString,
    Window, anchored, deferred, div, img, px,
};
use image::{Frame, RgbaImage};

use super::call_devices::DevicePicker;
use super::call_soundboard::CallSoundboard;
use crate::components::{Avatar, Button, h_flex, v_flex};
use crate::state::AppState;
use crate::theme::ActiveTheme as _;

/// Repaint rate while video is on screen, matching the capped frame rate of
/// the media side.
const REPAINT_INTERVAL: Duration = Duration::from_millis(66);

async fn report(
    result: impl std::future::Future<Output = anyhow::Result<()>> + Send + 'static,
) -> Option<String> {
    result.await.err().map(|err| format!("{err:#}"))
}

/// Runs a call command and shows its failure in the panel.
fn run_command(
    state: &Entity<AppState>,
    cx: &mut App,
    command: impl FnOnce(&diddy_core::Core) -> diddy_core::CoreFuture<()>,
) {
    let future = command(state.read(cx).core());
    state.update(cx, |state, cx| {
        state.calls.error = None;
        cx.notify();
    });
    let state = state.clone();
    cx.spawn(async move |cx| {
        if let Some(message) = report(future).await {
            tracing::warn!("call command failed: {message}");
            state.update(cx, |state, cx| {
                state.calls.error = Some(message);
                cx.notify();
            });
        }
    })
    .detach();
}

pub fn join_call(state: &Entity<AppState>, room_id: String, cx: &mut App) {
    state.update(cx, |state, cx| {
        state.calls.joining = true;
        state.calls.error = None;
        cx.notify();
    });
    let future = state.read(cx).core().join_call(room_id);
    let state = state.clone();
    cx.spawn(async move |cx| {
        let error = report(future).await;
        state.update(cx, |state, cx| {
            state.calls.joining = false;
            if let Some(message) = error {
                state.calls.error = Some(message);
            }
            cx.notify();
        });
    })
    .detach();
}

/// The room header's call control: "Join call", who is in it, or "Leave".
pub fn header_controls(state: &Entity<AppState>, room_id: &str, cx: &App) -> impl IntoElement {
    let theme = cx.theme();
    let calls = &state.read(cx).calls;
    let in_this = calls.in_call(room_id);
    let present = calls.participants_in(room_id).len();

    let label = if in_this {
        "Leave call"
    } else if present > 0 {
        "Join call"
    } else {
        "Start call"
    };
    let button = Button::new("room-call", label)
        .loading(calls.joining && !in_this)
        .on_click({
            let state = state.clone();
            let room_id = room_id.to_owned();
            move |_, _, cx| {
                if in_this {
                    run_command(&state, cx, |core| core.leave_call());
                } else {
                    join_call(&state, room_id.clone(), cx);
                }
            }
        });
    let button = if in_this {
        button.ghost()
    } else {
        button.primary()
    };

    h_flex()
        .gap_2()
        .when(present > 0 && !in_this, |el| {
            el.child(
                div()
                    .text_sm()
                    .text_color(theme.success)
                    .child(format!("{present} in call")),
            )
        })
        .child(button)
}

/// The panel below the room header while a call is running or just ended.
pub struct CallPanel {
    state: Entity<AppState>,
    soundboard: Entity<CallSoundboard>,
    /// The painted image per video stream, replaced when a newer frame arrives.
    images: HashMap<(String, VideoSource), PaintedFrame>,
    repainting: bool,
    devices: Entity<DevicePicker>,
    device_position: Option<Point<Pixels>>,
}

struct PaintedFrame {
    slot: FrameSlot,
    generation: u64,
    image: Option<Arc<RenderImage>>,
}

impl CallPanel {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let state = AppState::global(cx);
        let soundboard = cx.new(|cx| CallSoundboard::new(state.clone(), cx));
        cx.observe(&state, |this, _, cx| {
            this.ensure_repaint(cx);
            cx.notify();
        })
        .detach();
        Self {
            state,
            soundboard,
            images: HashMap::new(),
            repainting: false,
            devices: cx.new(DevicePicker::new),
            device_position: None,
        }
    }

    /// Frames arrive outside GPUI's knowledge, so while video is shown the
    /// panel repaints on a timer.
    fn ensure_repaint(&mut self, cx: &mut Context<Self>) {
        if self.repainting || !self.state.read(cx).calls.has_video() {
            return;
        }
        self.repainting = true;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(REPAINT_INTERVAL).await;
                let keep_going = this
                    .update(cx, |this, cx| {
                        let more = this.state.read(cx).calls.has_video();
                        if more {
                            cx.notify();
                        } else {
                            this.repainting = false;
                        }
                        more
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        })
        .detach();
    }

    /// The newest frame of a stream as an image, converting only when it changed.
    fn frame(
        &mut self,
        member_id: &str,
        source: VideoSource,
        slot: &FrameSlot,
        window: &mut Window,
    ) -> Option<Arc<RenderImage>> {
        let entry = self
            .images
            .entry((member_id.to_owned(), source))
            .or_insert_with(|| PaintedFrame {
                slot: slot.clone(),
                generation: 0,
                image: None,
            });
        if !entry.slot.same_as(slot) {
            entry.slot = slot.clone();
            entry.generation = 0;
            if let Some(old) = entry.image.take() {
                let _ = window.drop_image(old);
            }
        }
        if let Some((generation, frame)) = entry.slot.newer_than(entry.generation) {
            entry.generation = generation;
            // `video` hands over BGRA, which is what GPUI paints.
            if let Some(buffer) = RgbaImage::from_raw(frame.width, frame.height, frame.bgra.clone())
            {
                let image = Arc::new(RenderImage::new(vec![Frame::new(buffer)]));
                if let Some(old) = entry.image.replace(image) {
                    let _ = window.drop_image(old);
                }
            }
        }
        entry.image.clone()
    }

    fn forget_stale(&mut self, streams: &[VideoStream], window: &mut Window) {
        self.images.retain(|(member, source), painted| {
            let keep = streams
                .iter()
                .any(|v| v.member_id == *member && v.source == *source);
            if !keep && let Some(old) = painted.image.take() {
                let _ = window.drop_image(old);
            }
            keep
        });
    }

    fn device_popover(&self, position: Point<Pixels>, cx: &Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let close = cx.listener(|this, _, _, cx| {
            this.device_position = None;
            cx.notify();
        });
        deferred(
            anchored()
                .position(position)
                .snap_to_window_with_margin(px(8.))
                .child(
                    v_flex()
                        .id("call-device-popover")
                        .occlude()
                        .w(px(340.))
                        .p_2()
                        .rounded_md()
                        .border_1()
                        .border_color(theme.border)
                        .bg(theme.popover)
                        .text_color(theme.foreground)
                        .shadow_lg()
                        .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                            this.device_position = None;
                            cx.notify();
                        }))
                        .child(self.devices.clone())
                        .child(
                            h_flex()
                                .justify_end()
                                .child(Button::new("close-call-devices", "Done").on_click(close)),
                        ),
                ),
        )
        .with_priority(1)
    }
}

fn status_text(session: &CallSessionView) -> String {
    match &session.status {
        CallStatus::Connecting => "Connecting…".to_owned(),
        CallStatus::Connected => {
            let n = session.participants.len();
            format!("In call · {n} participant{}", if n == 1 { "" } else { "s" })
        }
        CallStatus::Reconnecting => "Connection lost, reconnecting…".to_owned(),
        CallStatus::Ended(Some(reason)) => reason.clone(),
        CallStatus::Ended(None) => "The call ended.".to_owned(),
    }
}

impl Render for CallPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let state = self.state.clone();
        let (session, error) = {
            let calls = &self.state.read(cx).calls;
            (calls.session.clone(), calls.error.clone())
        };

        let Some(session) = session else {
            self.forget_stale(&[], window);
            self.device_position = None;
            return match error {
                Some(message) => notice_bar(&theme, message, &state).into_any_element(),
                None => div().into_any_element(),
            };
        };
        self.forget_stale(&session.video, window);
        let ended = matches!(session.status, CallStatus::Ended(_));
        if ended {
            self.device_position = None;
        }
        let devices = Button::new("call-devices", "Devices").on_click(cx.listener(
            |this, event: &gpui::ClickEvent, _, cx| {
                let mut position = event.position();
                position.y += px(18.);
                this.device_position = Some(position);
                this.devices.update(cx, DevicePicker::refresh);
                this.soundboard.update(cx, CallSoundboard::close);
                cx.notify();
            },
        ));

        let tiles: Vec<_> = session
            .video
            .iter()
            .map(|stream| {
                let image = self.frame(&stream.member_id, stream.source, &stream.slot, window);
                let label = match (stream.source, stream.is_local) {
                    (VideoSource::Camera, true) => "You".to_owned(),
                    (VideoSource::Camera, false) => stream.user_id.clone(),
                    (VideoSource::ScreenShare, _) => format!("{} · screen", stream.user_id),
                };
                video_tile(
                    &theme,
                    image,
                    label,
                    stream.source == VideoSource::ScreenShare,
                )
            })
            .collect();

        let participants: Vec<_> = session
            .participants
            .iter()
            .map(|p| participant_chip(&theme, p))
            .collect();

        v_flex()
            .w_full()
            .flex_none()
            .p_3()
            .gap_3()
            .bg(theme.sidebar)
            .border_b_1()
            .border_color(theme.border)
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(status_text(&session)),
                    )
                    .when(session.encrypted && !ended, |el| {
                        el.child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child("End-to-end encrypted"),
                        )
                    }),
            )
            .children(
                session
                    .notice
                    .clone()
                    .map(|notice| div().text_sm().text_color(theme.warning).child(notice)),
            )
            .children(error.map(|message| div().text_sm().text_color(theme.danger).child(message)))
            .when(!tiles.is_empty(), |el| {
                el.child(h_flex().gap_2().flex_wrap().children(tiles))
            })
            .child(h_flex().gap_3().flex_wrap().children(participants))
            .child(controls(&session, &state, ended, &self.soundboard, devices))
            .children(
                self.device_position
                    .map(|position| self.device_popover(position, cx)),
            )
            .into_any_element()
    }
}

fn notice_bar(
    theme: &crate::theme::Theme,
    message: String,
    state: &Entity<AppState>,
) -> impl IntoElement {
    let state = state.clone();
    h_flex()
        .px_4()
        .py_2()
        .gap_3()
        .bg(theme.danger)
        .text_color(theme.danger_foreground)
        .child(div().flex_1().child(message))
        .child(
            Button::new("call-error-dismiss", "Dismiss")
                .ghost()
                .on_click(move |_, _, cx| {
                    state.update(cx, |state, cx| {
                        state.calls.dismiss();
                        cx.notify();
                    });
                }),
        )
}

fn video_tile(
    theme: &crate::theme::Theme,
    image: Option<Arc<RenderImage>>,
    label: String,
    screen: bool,
) -> impl IntoElement {
    let (width, height) = if screen {
        (px(480.), px(270.))
    } else {
        (px(240.), px(135.))
    };
    v_flex()
        .w(width)
        .gap_1()
        .child(
            div()
                .w(width)
                .h(height)
                .rounded_md()
                .overflow_hidden()
                .bg(theme.background)
                .border_1()
                .border_color(theme.border)
                .children(image.map(|image| {
                    img(ImageSource::Render(image))
                        .size_full()
                        .object_fit(ObjectFit::Contain)
                })),
        )
        .child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .truncate()
                .child(SharedString::from(label)),
        )
}

fn participant_chip(theme: &crate::theme::Theme, p: &CallParticipant) -> impl IntoElement {
    // The speaking ring is a border around the avatar.
    let ring = if p.speaking {
        theme.success
    } else {
        gpui::transparent_black()
    };
    let mut flags = Vec::new();
    if p.mic_muted {
        flags.push("muted");
    }
    if p.screen_sharing {
        flags.push("sharing");
    }
    if p.camera_on {
        flags.push("camera");
    }
    if p.hand_raised {
        flags.push("hand raised");
    }
    if !p.connected {
        flags.push("connecting");
    }
    let name = if p.is_local {
        format!("{} (you)", p.user_id)
    } else {
        p.user_id.clone()
    };
    v_flex()
        .w(px(96.))
        .items_center()
        .gap_1()
        .child(
            div()
                .p(px(2.))
                .rounded_full()
                .border_2()
                .border_color(ring)
                .child(Avatar::new(p.user_id.clone()).size(px(40.))),
        )
        .child(
            div()
                .text_xs()
                .max_w(px(96.))
                .truncate()
                .child(SharedString::from(name)),
        )
        .child(
            div()
                .text_xs()
                .text_color(if p.mic_muted {
                    theme.warning
                } else {
                    theme.muted_foreground
                })
                .child(SharedString::from(flags.join(" · "))),
        )
}

fn controls(
    session: &CallSessionView,
    state: &Entity<AppState>,
    ended: bool,
    soundboard: &Entity<CallSoundboard>,
    devices: Button,
) -> impl IntoElement {
    if ended {
        let state = state.clone();
        return h_flex()
            .child(
                Button::new("call-close", "Close")
                    .ghost()
                    .on_click(move |_, _, cx| {
                        state.update(cx, |state, cx| {
                            state.calls.dismiss();
                            cx.notify();
                        });
                    }),
            )
            .into_any_element();
    }
    let toggle = |id: &'static str, label: &'static str, on: bool| {
        let button = Button::new(id, label);
        if on { button.primary() } else { button.ghost() }
    };
    let (muted, deafened, sharing) = (session.muted, session.deafened, session.screen_sharing);
    h_flex()
        .gap_2()
        .flex_wrap()
        .child(
            toggle("call-mute", if muted { "Unmute" } else { "Mute" }, muted).on_click({
                let state = state.clone();
                move |_, _, cx| run_command(&state, cx, |core| core.set_call_muted(!muted))
            }),
        )
        .child(
            toggle(
                "call-deafen",
                if deafened { "Undeafen" } else { "Deafen" },
                deafened,
            )
            .on_click({
                let state = state.clone();
                move |_, _, cx| run_command(&state, cx, |core| core.set_call_deafened(!deafened))
            }),
        )
        .child(
            toggle(
                "call-camera",
                if session.camera_on {
                    "Turn camera off"
                } else {
                    "Turn camera on"
                },
                session.camera_on,
            )
            .disabled(!diddy_core::CAMERA_CAPTURE_AVAILABLE)
            .on_click({
                let state = state.clone();
                let on = !session.camera_on;
                move |_, _, cx| run_command(&state, cx, |core| core.set_call_camera(on))
            }),
        )
        .child(
            toggle(
                "call-share",
                if sharing {
                    "Stop sharing"
                } else {
                    "Share screen"
                },
                sharing,
            )
            .on_click({
                let state = state.clone();
                move |_, _, cx| {
                    if sharing {
                        run_command(&state, cx, |core| core.stop_call_screen_share());
                    } else {
                        run_command(&state, cx, |core| core.start_call_screen_share(None));
                    }
                }
            }),
        )
        .child(soundboard.clone())
        .child(devices)
        .child(div().flex_1())
        .child(Button::new("call-leave", "Leave").primary().on_click({
            let state = state.clone();
            move |_, _, cx| run_command(&state, cx, |core| core.leave_call())
        }))
        .into_any_element()
}
