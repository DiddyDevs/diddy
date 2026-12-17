//! The banner for calls we are being invited to: a green phone tile, who is
//! calling and a round reject and answer button, floating at the top of the
//! window (`IncomingCall` of the previous client; the drop-in animation is
//! not ported).

use diddy_core::{IncomingCall, IncomingCallKind};
use gpui::prelude::*;
use gpui::{AnyElement, App, Entity, FontWeight, SharedString, Window, div, px, rgb};

use super::call::join_call;
use crate::call_state::{ANSWER_ENDS_CALL, CallPrefs, answer_joins, incoming_text};
use crate::components::{Tooltip, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::state::AppState;
use crate::theme::ActiveTheme as _;

/// Call colours are the same in every theme, like on phones.
const GREEN: u32 = 0x30d158;
const RED: u32 = 0xff453a;
const CARD_HEIGHT: f32 = 60.;

/// All banners, stacked below the top edge of the window; empty when nobody calls.
pub fn render(state: &Entity<AppState>, cx: &App) -> Option<AnyElement> {
    let calls = state.read(cx).calls.incoming();
    if calls.is_empty() {
        return None;
    }
    crate::watch_together::cover();
    Some(
        v_flex()
            .absolute()
            .top(px(10.))
            .left_0()
            .right_0()
            .items_center()
            .gap(px(8.))
            .children(calls.iter().map(|call| banner(state, call, cx)))
            .into_any_element(),
    )
}

fn banner(state: &Entity<AppState>, call: &IncomingCall, cx: &App) -> AnyElement {
    let theme = cx.theme();
    // Buttons need an id of their own per row.
    let id = |action: &str| SharedString::from(format!("{action}-call-{}", call.room_id));
    let (title, subtitle) = incoming_text(call);
    let joins = answer_joins(state.read(cx).calls.active_room(), &call.room_id);
    let subtitle = if joins {
        subtitle
    } else {
        ANSWER_ENDS_CALL.to_owned()
    };
    let ring = call.kind == IncomingCallKind::Ring;

    let circle = |id: SharedString, color: u32, tip: &'static str| {
        div()
            .id(id)
            .size(px(40.))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .bg(rgb(color))
            .text_color(gpui::white())
            .cursor_pointer()
            .hover(|el| el.opacity(0.9))
            .active(|el| el.opacity(0.8))
            .tooltip(move |_: &mut Window, cx| Tooltip::text(tip, cx))
    };
    // In another call, the room's prescreen asks before that call ends.
    let answer = circle(
        id("join"),
        GREEN,
        if joins { "Answer" } else { "Open the call" },
    )
    .child(icon(Icon::Phone, px(22.)).filled(true))
    .on_click({
        let state = state.clone();
        let room_id = call.room_id.clone();
        move |_, _, cx| {
            state.update(cx, |state, cx| state.reveal_room(room_id.clone(), cx));
            if joins {
                join_call(&state, room_id.clone(), CallPrefs::ANSWER, cx);
            }
        }
    });
    let reject = if ring {
        circle(id("decline"), RED, "Reject")
            .child(icon(Icon::PhoneDown, px(22.)).filled(true))
            .on_click({
                let state = state.clone();
                let room_id = call.room_id.clone();
                move |_, _, cx| {
                    let request = state.read(cx).core().decline_call(room_id.clone());
                    close(&state, &room_id, cx);
                    cx.background_spawn(async move {
                        if let Err(err) = request.await {
                            tracing::warn!("declining the call failed: {err:#}");
                        }
                    })
                    .detach();
                }
            })
    } else {
        circle(id("dismiss"), RED, "Ignore")
            .child(icon(Icon::Cross, px(18.)))
            .on_click({
                let state = state.clone();
                let room_id = call.room_id.clone();
                move |_, _, cx| {
                    state.read(cx).core().dismiss_incoming_call(&room_id);
                    close(&state, &room_id, cx);
                }
            })
    };

    h_flex()
        // The banner floats over the header: clicks must not reach it.
        .occlude()
        .w(px(420.))
        .max_w_full()
        .h(px(CARD_HEIGHT))
        .pl(px(10.))
        .pr(px(10.))
        .gap(px(12.))
        .rounded(px(22.))
        .bg(theme.surface_variant)
        .text_color(theme.foreground)
        .border_1()
        .border_color(theme.foreground.opacity(0.1))
        .shadow(super::call::banner_shadow())
        .child(
            div()
                .size(px(40.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(12.))
                .bg(rgb(GREEN))
                .text_color(gpui::white())
                .child(icon(Icon::Phone, px(22.)).filled(true)),
        )
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap(px(1.))
                .child(
                    div()
                        .truncate()
                        .text_size(px(15.))
                        .line_height(px(19.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(title),
                )
                .child(
                    div()
                        .truncate()
                        .text_size(px(13.))
                        .line_height(px(17.))
                        .text_color(theme.foreground.opacity(0.6))
                        .child(subtitle),
                ),
        )
        .child(h_flex().gap(px(8.)).child(reject).child(answer))
        .into_any_element()
}

/// Removes the banner and stops the ring right away.
fn close(state: &Entity<AppState>, room_id: &str, cx: &mut App) {
    state.update(cx, |state, cx| {
        state.calls.end_incoming(room_id);
        state.sync_ringing(cx);
        cx.notify();
    });
}
