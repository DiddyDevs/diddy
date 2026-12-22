use diddy_core::{CallSessionView, CallStatus};
use gpui::prelude::*;
use gpui::{AnyElement, Entity, FontWeight, Hsla, div, linear_gradient, px};

use super::run_command;
use super::widgets::{Tone, soft};
use crate::call_state::{self, CallLock};
use crate::components::{Tooltip, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::state::AppState;
use crate::theme::{ActiveTheme as _, Theme, font_size, radius};

/// The three signal bars, with the ping to the call server under them.
fn signal_bars(session: &CallSessionView, theme: &Theme) -> impl IntoElement + use<> {
    let signal = call_state::call_signal(&session.status, session.ping_ms);
    let color = if signal.poor {
        theme.warning
    } else {
        theme.success
    };
    let tip = call_state::ping_label(session.ping_ms);
    v_flex()
        .id("call-panel-ping")
        .flex_none()
        .items_center()
        .tooltip(move |_, cx| Tooltip::text(tip.clone(), cx))
        .child(
            h_flex()
                .items_end()
                .gap(px(2.))
                .h(px(20.))
                .pb(px(3.))
                .children((1..=3).map(move |bar| {
                    div()
                        .w(px(3.))
                        .h(px(5. + 4.5 * (bar - 1) as f32))
                        .rounded(px(1.2))
                        .bg(color)
                        .opacity(if signal.bars >= bar { 1. } else { 0.3 })
                })),
        )
        .children(session.ping_ms.map(|ms| {
            div()
                .text_size(px(10.))
                .line_height(px(11.))
                .text_color(color)
                .child(diddy_i18n::t!("{{ms}} ms", ms = ms))
        }))
}

/// Whether the call is encrypted and everyone's key is there; orange with the
/// number of missing keys, red with the number of refused ones.
fn encryption_lock(session: &CallSessionView, theme: &Theme) -> impl IntoElement + use<> {
    let lock = CallLock::of(session);
    let missing = lock.count();
    let (glyph, color) = match lock {
        CallLock::NotEncrypted => (Icon::Warning, theme.foreground.opacity(0.6)),
        CallLock::Encrypted => (Icon::Lock, theme.success),
        CallLock::KeysMissing(_) => (Icon::Lock, theme.warning),
        CallLock::KeysRefused { .. } => (Icon::Lock, theme.danger),
    };
    h_flex()
        .id("call-panel-lock")
        .flex_none()
        .gap(px(2.))
        .text_color(color)
        .tooltip(move |_, cx| Tooltip::explained(lock.title(), lock.explanation(), cx))
        .child(icon(glyph, px(16.)).filled(true))
        .children(missing.map(|count| {
            div()
                .text_size(px(font_size::CAPTION))
                .font_weight(FontWeight::SEMIBOLD)
                .child(count.to_string())
        }))
}

/// The card, or `None` when we are in no call.
pub fn call_panel(state: &Entity<AppState>, cx: &gpui::App) -> Option<AnyElement> {
    let theme = cx.theme().clone();
    let app = state.read(cx);
    let session: CallSessionView = app.calls.session.clone()?;
    if matches!(session.status, CallStatus::Ended(_)) {
        return None;
    }
    let room_name = app
        .rooms
        .iter()
        .find(|room| room.id == session.room_id)
        .map_or_else(|| session.room_id.clone(), |room| room.title().to_owned());
    let mut seen = std::collections::HashSet::new();
    let people = session
        .participants
        .iter()
        .filter(|p| seen.insert(p.user_id.as_str()))
        .count();
    let room_id = session.room_id.clone();
    let (sharing, camera) = (session.screen_sharing, session.camera_on);

    let button = |id: &'static str, glyph: Icon, on: bool, tip: &'static str| {
        let (bg, fg): (Hsla, Hsla) = if on {
            soft(&theme, Tone::Success)
        } else {
            (theme.list_hover, theme.foreground)
        };
        div()
            .id(id)
            .flex_1()
            .min_w_0()
            .h(px(32.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(radius::CONTROL)
            .bg(bg)
            .text_color(fg)
            .cursor_pointer()
            .hover(move |el| el.bg(super::widgets::hovered(bg, fg)))
            .tooltip(move |_, cx| Tooltip::text(tip, cx))
            .child(icon(glyph, px(16.)).filled(on))
    };

    Some(
        v_flex()
            .id("call-panel")
            .flex_none()
            .w_full()
            .pt(px(10.))
            .px(px(8.))
            .pb(px(8.))
            .gap(px(8.))
            .border_b_1()
            .border_color(theme.border)
            .bg(linear_gradient(
                180.,
                gpui::linear_color_stop(theme.primary.opacity(0.09), 0.),
                gpui::linear_color_stop(theme.primary.opacity(0.), 1.),
            ))
            .child(
                h_flex()
                    .gap(px(8.))
                    .child(signal_bars(&session, &theme))
                    .child(
                        v_flex()
                            .id("call-panel-room")
                            .flex_1()
                            .min_w_0()
                            .gap(px(1.))
                            .mx(px(-4.))
                            .my(px(-3.))
                            .px(px(4.))
                            .py(px(3.))
                            .rounded(radius::CONTROL)
                            .cursor_pointer()
                            .hover(|el| el.bg(theme.list_hover))
                            .tooltip({
                                let tip =
                                    diddy_i18n::t!("Open {{room_name}}", room_name = room_name);
                                move |_, cx| Tooltip::text(tip.clone(), cx)
                            })
                            .on_click({
                                let state = state.clone();
                                move |_, _, cx| {
                                    let room_id = room_id.clone();
                                    state.update(cx, |state, cx| state.reveal_room(room_id, cx));
                                }
                            })
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(font_size::BODY))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(diddy_i18n::t!("In voice chat")),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(font_size::CAPTION))
                                    .text_color(theme.foreground.opacity(0.6))
                                    .child(diddy_i18n::t!(
                                        "Connected to {{room_name}}",
                                        room_name = room_name
                                    )),
                            ),
                    )
                    .child(encryption_lock(&session, &theme))
                    .child(
                        h_flex()
                            .flex_none()
                            .gap(px(4.))
                            .px(px(4.))
                            .text_color(theme.foreground.opacity(0.8))
                            .text_size(px(font_size::BODY))
                            .font_weight(FontWeight::MEDIUM)
                            .child(icon(Icon::User, px(16.)).filled(true))
                            .child(people.to_string()),
                    ),
            )
            .child(
                h_flex()
                    .gap(px(6.))
                    .child(
                        button(
                            "panel-share",
                            Icon::ScreenShare,
                            sharing,
                            if sharing {
                                diddy_i18n::t!("Stop screen share")
                            } else {
                                diddy_i18n::t!("Share screen")
                            },
                        )
                        .on_click({
                            let state = state.clone();
                            move |_, _, cx| {
                                if sharing {
                                    run_command(&state, cx, |core| core.stop_call_screen_share());
                                } else {
                                    run_command(&state, cx, |core| {
                                        core.start_call_screen_share(None)
                                    });
                                }
                            }
                        }),
                    )
                    .child(
                        button(
                            "panel-camera",
                            if camera {
                                Icon::VideoCamera
                            } else {
                                Icon::VideoCameraMute
                            },
                            camera,
                            if camera {
                                diddy_i18n::t!("Stop camera")
                            } else {
                                diddy_i18n::t!("Start camera")
                            },
                        )
                        .on_click({
                            let state = state.clone();
                            move |_, _, cx| {
                                run_command(&state, cx, |core| core.set_call_camera(!camera))
                            }
                        }),
                    )
                    .child(
                        div()
                            .id("panel-hangup")
                            .flex_grow(1.35)
                            .flex_basis(px(0.))
                            .min_w_0()
                            .h(px(32.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded_full()
                            .bg(theme.danger)
                            .text_color(theme.danger_foreground)
                            .cursor_pointer()
                            .hover(|el| el.opacity(0.9))
                            .tooltip(|_, cx| Tooltip::text(diddy_i18n::t!("Leave call"), cx))
                            .on_click({
                                let state = state.clone();
                                move |_, _, cx| run_command(&state, cx, |core| core.leave_call())
                            })
                            .child(icon(Icon::PhoneDown, px(16.)).filled(true)),
                    ),
            )
            .into_any_element(),
    )
}
