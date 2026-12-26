use diddy_core::{IncomingCall, IncomingCallKind};
use gpui::prelude::*;
use gpui::{
    AnyElement, App, ClickEvent, Entity, FontWeight, Hsla, SharedString, Window, div, px, rgb,
};

use super::call::join_call;
use crate::avatar_motion_model::AvatarPlace;
use crate::call_state::{
    ANSWER_ENDS_CALL, CallPrefs, answer_joins, answers_with_camera, incoming_text,
};
use crate::components::motion::{self, From};
use crate::components::{Avatar, Tooltip, focus, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::state::AppState;
use crate::theme::{ActiveTheme as _, font_size, fs, radius};

/// The call colours are the same in every theme, like on phones, and dark
/// enough for white text.
const GREEN: u32 = 0x1a7f3c;
const RED: u32 = 0xc92a2a;

/// All cards, stacked below the top edge of the window; empty when nobody
/// calls. They lie over the settings and dialogs too: a call does not wait.
pub fn render(state: &Entity<AppState>, cx: &App) -> Option<AnyElement> {
    let ui = &state.read(cx).calls;
    // The call screen of a phone asks the same and lies under the cards.
    let open = ui.screen();
    let calls = ui.incoming().iter();
    let calls: Vec<_> = calls
        .filter(|call| Some(call.room_id.as_str()) != open)
        .collect();
    if calls.is_empty() {
        return None;
    }
    crate::plugin_page::cover();
    Some(
        v_flex()
            .absolute()
            .top(super::phone::insets().top + px(12.))
            .left_0()
            .right_0()
            .items_center()
            .gap(px(8.))
            .children(calls.into_iter().map(|call| {
                motion::appear(
                    card(state, call, cx),
                    SharedString::from(format!("incoming-{}", call.room_id)),
                    motion::CALM,
                    From::Above,
                )
            }))
            .into_any_element(),
    )
}

/// Shows the call of `room_id` and, if one click `joins` it, enters it.
fn answer(
    state: &Entity<AppState>,
    room_id: &str,
    joins: bool,
    prefs: CallPrefs,
) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
    let state = state.clone();
    let room_id = room_id.to_owned();
    move |_, _, cx| {
        crate::uncover_rooms(cx);
        state.update(cx, |state, cx| {
            // On a phone the call lies over whatever the user was doing.
            if state.phone {
                state.show_call(room_id.clone(), cx);
            } else {
                state.reveal_room(room_id.clone(), cx);
            }
        });
        if joins {
            join_call(&state, room_id.clone(), prefs, cx);
        }
    }
}

/// One of the two wide buttons.
fn button(
    id: SharedString,
    glyph: Icon,
    label: &'static str,
    (fill, text): (Hsla, Hsla),
    cx: &App,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let button = h_flex()
        .id(id)
        .flex_1()
        .min_w_0()
        .min_h(fs(40.))
        .px(px(12.))
        .gap(px(8.))
        .justify_center()
        .rounded(radius::CONTROL)
        .bg(fill)
        .text_color(text)
        .text_size(fs(font_size::BODY))
        .font_weight(FontWeight::SEMIBOLD);
    focus::control(button, cx.theme())
        .cursor_pointer()
        .hover(|el| el.opacity(0.9))
        .active(|el| el.opacity(0.8))
        .child(icon(glyph, px(18.)).filled(true))
        .child(div().min_w_0().truncate().child(label))
        .on_click(on_click)
}

fn card(state: &Entity<AppState>, call: &IncomingCall, cx: &App) -> gpui::Div {
    let theme = cx.theme();
    // Buttons need an id of their own per card.
    let id = |action: &str| SharedString::from(format!("{action}-call-{}", call.room_id));
    let (title, subtitle) = incoming_text(call);
    let joins = answer_joins(state.read(cx).calls.active_room(), &call.room_id);
    let ring = call.kind == IncomingCallKind::Ring;
    let accept = button(
        id("join"),
        Icon::Phone,
        // In another call, the room's prescreen asks before that call ends.
        if joins {
            diddy_i18n::t!("Accept")
        } else {
            diddy_i18n::t!("Open the call")
        },
        (rgb(GREEN).into(), gpui::white()),
        cx,
        answer(state, &call.room_id, joins, CallPrefs::ANSWER),
    );
    let camera = answers_with_camera(call, joins).then(|| {
        let button = h_flex()
            .id(id("camera"))
            .flex_shrink_0()
            .size(fs(40.))
            .justify_center()
            .rounded(radius::CONTROL)
            .bg(rgb(GREEN))
            .text_color(gpui::white());
        focus::control(button, theme)
            .cursor_pointer()
            .hover(|el| el.opacity(0.9))
            .active(|el| el.opacity(0.8))
            .child(icon(Icon::VideoCamera, px(18.)).filled(true))
            .tooltip(|_, cx| Tooltip::text(diddy_i18n::t!("Accept with camera"), cx))
            .on_click(answer(
                state,
                &call.room_id,
                joins,
                CallPrefs::ANSWER_WITH_CAMERA,
            ))
    });
    let decline = button(
        id(if ring { "decline" } else { "dismiss" }),
        if ring { Icon::PhoneDown } else { Icon::Cross },
        if ring {
            diddy_i18n::t!("Decline")
        } else {
            diddy_i18n::t!("Ignore")
        },
        // Ignoring turns nobody down.
        if ring {
            (rgb(RED).into(), gpui::white())
        } else {
            (theme.list_active, theme.foreground)
        },
        cx,
        {
            let state = state.clone();
            let room_id = call.room_id.clone();
            move |_, _, cx| {
                if ring {
                    let request = state.read(cx).core().decline_call(room_id.clone());
                    crate::spawn_request(cx, async move {
                        if let Err(err) = request.await {
                            tracing::warn!("declining the call failed: {err:#}");
                        }
                    })
                    .detach();
                } else {
                    state.read(cx).core().dismiss_incoming_call(&room_id);
                }
                close(&state, &room_id, cx);
            }
        },
    );

    v_flex()
        // The card floats over the header: clicks must not reach it.
        .occlude()
        .w(px(360.))
        .max_w_full()
        .p(px(16.))
        .gap(px(16.))
        .rounded(radius::SHEET)
        .bg(theme.menu)
        .text_color(theme.foreground)
        .border_1()
        .border_color(theme.rim)
        .shadow(theme.shadow_3())
        .child(
            h_flex()
                .gap(px(12.))
                .child(
                    Avatar::new(call.caller_name.clone())
                        .seed(call.caller_id.clone())
                        .place(AvatarPlace::Calls)
                        .image(call.caller_avatar_url.clone())
                        .size(px(48.)),
                )
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap(px(2.))
                        .child(
                            div()
                                .truncate()
                                .text_size(fs(font_size::CALLOUT))
                                .line_height(fs(20.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(title),
                        )
                        .child(
                            div()
                                .truncate()
                                .text_size(fs(font_size::BODY))
                                .line_height(fs(18.))
                                .text_color(theme.muted_foreground)
                                .child(subtitle),
                        )
                        .when(!joins, |el| {
                            el.child(
                                div()
                                    .text_size(fs(font_size::CAPTION))
                                    .line_height(fs(16.))
                                    .text_color(theme.warning)
                                    .child(diddy_i18n::text(ANSWER_ENDS_CALL)),
                            )
                        }),
                ),
        )
        .child(
            h_flex()
                .gap(px(8.))
                .child(decline)
                .child(accept)
                .children(camera),
        )
}

/// Removes the banner and stops the ring right away.
fn close(state: &Entity<AppState>, room_id: &str, cx: &mut App) {
    state.update(cx, |state, cx| {
        state.calls.end_incoming(room_id);
        state.sync_ringing(cx);
        cx.notify();
    });
}
