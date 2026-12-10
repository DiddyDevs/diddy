//! The banner for calls we are being invited to: who, where, and join,
//! decline or dismiss.

use diddy_core::{IncomingCall, IncomingCallKind};
use gpui::prelude::*;
use gpui::{App, Div, Entity, FontWeight, SharedString, div, px};

use super::call::join_call;
use crate::call_state::incoming_headline;
use crate::components::{Avatar, Button, h_flex};
use crate::state::AppState;
use crate::theme::ActiveTheme as _;

/// One row per incoming call.
pub fn render(state: &Entity<AppState>, cx: &App) -> Vec<Div> {
    state
        .read(cx)
        .calls
        .incoming()
        .iter()
        .map(|call| banner(state, call, cx))
        .collect()
}

fn banner(state: &Entity<AppState>, call: &IncomingCall, cx: &App) -> Div {
    let theme = cx.theme();
    // Buttons need an id of their own per row.
    let id = |action: &str| SharedString::from(format!("{action}-call-{}", call.room_id));

    let join = Button::new(id("join"), "Join").primary().on_click({
        let state = state.clone();
        let room_id = call.room_id.clone();
        move |_, _, cx| {
            state.update(cx, |state, cx| state.reveal_room(room_id.clone(), cx));
            join_call(&state, room_id.clone(), cx);
        }
    });
    let decline = (call.kind == IncomingCallKind::Ring).then(|| {
        let state = state.clone();
        let room_id = call.room_id.clone();
        Button::new(id("decline"), "Decline").on_click(move |_, _, cx| {
            let request = state.read(cx).core().decline_call(room_id.clone());
            close(&state, &room_id, cx);
            cx.background_spawn(async move {
                if let Err(err) = request.await {
                    tracing::warn!("declining the call failed: {err:#}");
                }
            })
            .detach();
        })
    });
    let dismiss = Button::new(id("dismiss"), "Dismiss").on_click({
        let state = state.clone();
        let room_id = call.room_id.clone();
        move |_, _, cx| {
            state.read(cx).core().dismiss_incoming_call(&room_id);
            close(&state, &room_id, cx);
        }
    });

    h_flex()
        .flex_wrap()
        .px_4()
        .py_2()
        .gap_3()
        .border_b_1()
        .border_color(theme.border)
        .bg(theme.popover)
        .child(
            Avatar::new(call.caller_name.clone())
                .image(call.caller_avatar_url.clone())
                .size(px(32.)),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .child(incoming_headline(call)),
        )
        .child(join)
        .children(decline)
        .child(dismiss)
}

/// Removes the banner and stops the ring right away.
fn close(state: &Entity<AppState>, room_id: &str, cx: &mut App) {
    state.update(cx, |state, cx| {
        state.calls.end_incoming(room_id);
        state.sync_ringing(cx);
        cx.notify();
    });
}
