use diddy_core::{CallSessionView, CallStatus};
use gpui::prelude::*;
use gpui::{AnyElement, Entity, FontWeight, div, px};

use super::clock::CallClock;
use super::controls::share_label;
use super::widgets::{Tone, hovered, soft};
use super::{run_command, set_camera, toggle_share};
use crate::call_state::{self, CallLock, CallUiState};
use crate::components::{Tooltip, focus, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::state::AppState;
use crate::theme::{ActiveTheme as _, Theme, font_size, fs, radius};

/// The three signal bars; the ping to the call server is their tooltip.
pub(super) fn signal_bars(session: &CallSessionView, theme: &Theme) -> impl IntoElement + use<> {
    let signal = call_state::call_signal(&session.status, session.ping_ms);
    let color = if signal.poor {
        theme.warning
    } else {
        theme.success
    };
    let tip = call_state::ping_label(session.ping_ms);
    h_flex()
        .id("call-panel-ping")
        .flex_none()
        .items_end()
        .gap(px(2.))
        .h(px(16.))
        .pb(px(1.))
        .tooltip(move |_, cx| Tooltip::text(tip.clone(), cx))
        .children((1..=3).map(move |bar| {
            div()
                .w(px(3.))
                .h(px(5. + 4. * (bar - 1) as f32))
                .rounded(px(1.))
                .bg(color)
                .opacity(if signal.bars >= bar { 1. } else { 0.3 })
        }))
}

/// Whether the call is encrypted and everyone's key is there; orange with the
/// number of missing keys, red with the number of refused ones.
pub(super) fn encryption_lock(
    session: &CallSessionView,
    theme: &Theme,
) -> impl IntoElement + use<> {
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
                .text_size(fs(font_size::CAPTION))
                .font_weight(FontWeight::SEMIBOLD)
                .child(count.to_string())
        }))
}

/// What the panel says after the name of the room, until the clock runs.
pub(super) fn status_label(status: &CallStatus) -> Option<&'static str> {
    match status {
        CallStatus::Connecting => Some(diddy_i18n::t!("Connecting\u{2026}")),
        CallStatus::Ringing => Some(diddy_i18n::t!("Calling\u{2026}")),
        CallStatus::Reconnecting => Some(diddy_i18n::t!("Reconnecting\u{2026}")),
        CallStatus::Connected | CallStatus::Ended(_) => None,
    }
}

/// Whether to say that one talks while muted. The settings are only read while somebody does.
pub(super) fn muted_hint(session: &CallSessionView, calls: &CallUiState, cx: &gpui::App) -> bool {
    session.talking_muted
        && call_state::muted_talk_shown(
            session,
            crate::push_to_talk::starts_closed(cx),
            calls.phone_microphone().is_some(),
        )
}

/// What the card and the strips of a phone say then.
pub(super) fn muted_label() -> &'static str {
    diddy_i18n::t!("You are muted")
}

/// The card over the user panel, whose microphone and sound buttons belong to
/// it, or `None` when we are in no call.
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
    let room_id = session.room_id.clone();
    let sharing = session.screen_sharing;
    let camera = app.calls.phone_camera().unwrap_or(session.camera_on);
    let hint = muted_hint(&session, &app.calls, cx);
    let status = if hint {
        Some(muted_label())
    } else {
        status_label(&session.status)
    };

    let button = |id: &'static str, glyph: Icon, tone: Tone, tip: String| {
        let (bg, fg) = match tone {
            Tone::Neutral => (theme.list_active, theme.foreground),
            tone => soft(&theme, tone),
        };
        let button = div()
            .id(id)
            .flex_1()
            .min_w_0()
            .h(px(32.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(radius::SMALL)
            .bg(bg)
            .text_color(fg);
        focus::control(button, &theme)
            .cursor_pointer()
            .hover(move |el| el.bg(hovered(bg, fg)))
            .tooltip(move |_, cx| Tooltip::text(tip.clone(), cx))
            .child(icon(glyph, px(18.)).filled(tone != Tone::Neutral))
    };
    let on = |on: bool| if on { Tone::Primary } else { Tone::Neutral };

    let hover = theme.list_hover;
    let tip = diddy_i18n::t!("Open {{room_name}}", room_name = room_name);
    let room = focus::control(
        h_flex()
            .id("call-panel-room")
            .min_w_0()
            .gap(px(8.))
            .px(px(8.))
            .py(px(4.))
            .rounded(radius::SMALL),
        &theme,
    )
    .cursor_pointer()
    .hover(move |el| el.bg(hover))
    .tooltip(move |_, cx| Tooltip::text(tip.clone(), cx))
    .on_click({
        let state = state.clone();
        move |_, _, cx| {
            let room_id = room_id.clone();
            state.update(cx, |state, cx| state.reveal_room(room_id, cx));
        }
    })
    .child(
        v_flex()
            .flex_1()
            .min_w_0()
            .child(
                div()
                    .truncate()
                    .text_size(fs(font_size::BODY))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(room_name),
            )
            .child(
                h_flex()
                    .gap(px(6.))
                    .text_size(fs(font_size::CAPTION))
                    .text_color(if hint || session.status == CallStatus::Reconnecting {
                        theme.warning
                    } else {
                        theme.success
                    })
                    .child(match status {
                        Some(status) => div().truncate().child(status).into_any_element(),
                        None => h_flex()
                            .gap(px(4.))
                            .child(diddy_i18n::t!("In call"))
                            .child("\u{b7}")
                            .child(CallClock)
                            .into_any_element(),
                    }),
            ),
    )
    .child(signal_bars(&session, &theme))
    .child(encryption_lock(&session, &theme));

    Some(
        v_flex()
            .id("call-panel")
            .flex_none()
            .w_full()
            .p(px(8.))
            .gap(px(8.))
            .border_b_1()
            .border_color(theme.border)
            .child(room)
            .child(
                h_flex()
                    .gap(px(6.))
                    .child(
                        button(
                            "panel-camera",
                            if camera {
                                Icon::VideoCamera
                            } else {
                                Icon::VideoCameraMute
                            },
                            on(camera),
                            if camera {
                                diddy_i18n::t!("Turn off camera")
                            } else {
                                diddy_i18n::t!("Turn on camera")
                            }
                            .to_owned(),
                        )
                        .on_click({
                            let state = state.clone();
                            move |_, _, cx| set_camera(&state, !camera, cx)
                        }),
                    )
                    .child(
                        button(
                            "panel-share",
                            Icon::ScreenShare,
                            on(sharing),
                            share_label(sharing).to_owned(),
                        )
                        .on_click({
                            let state = state.clone();
                            move |_, _, cx| toggle_share(&state, sharing, cx)
                        }),
                    )
                    .child(
                        focus::control(
                            div()
                                .id("panel-hangup")
                                .flex_1()
                                .min_w_0()
                                .h(px(32.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(radius::SMALL)
                                .bg(theme.danger)
                                .text_color(theme.danger_foreground),
                            &theme,
                        )
                        .cursor_pointer()
                        .hover(|el| el.opacity(0.9))
                        .tooltip(|_, cx| Tooltip::text(diddy_i18n::t!("Leave call"), cx))
                        .on_click({
                            let state = state.clone();
                            move |_, _, cx| run_command(&state, cx, |core| core.leave_call())
                        })
                        .child(icon(Icon::PhoneDown, px(18.)).filled(true)),
                    ),
            )
            .into_any_element(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_call_that_is_up_shows_its_clock() {
        assert_eq!(status_label(&CallStatus::Connected), None);
        assert_eq!(status_label(&CallStatus::Ringing), Some("Calling…"));
        assert!(status_label(&CallStatus::Reconnecting).is_some());
    }
}
