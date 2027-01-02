//! The call as a phone shows it where it is not on screen: a slim strip under the header of a
//! chat, and a bar over the lists. Both lead to the call screen.

use diddy_core::{CallStatus, RoomSummary};
use gpui::prelude::*;
use gpui::{AnyElement, App, Div, Entity, FontWeight, Hsla, SharedString, Stateful, div, px};

use super::clock::CallClock;
use super::panel::{muted_hint, muted_label, status_label};
use super::words::{in_call_line, people_count};
use super::{press_microphone, run_command, start_call};
use crate::avatar_motion_model::AvatarPlace;
use crate::call_state::CallUiState;
use crate::components::press::rounded_press_mark;
use crate::components::{Avatar, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::native::{Haptic, haptic};
use crate::phone_model::TOUCH_TARGET;
use crate::state::AppState;
use crate::theme::{ActiveTheme as _, Theme};

/// How high the capsule in a chat is.
const CAPSULE: f32 = 36.;
/// Most faces in front of who is in a call.
const FACES: usize = 3;

/// What the strip in a chat is about.
#[derive(Debug, PartialEq, Eq)]
enum Strip<'a> {
    /// The call we are in or getting into, whichever room it is in.
    Ours(&'a str),
    /// Joining the call of this room failed, or our call here broke.
    Broken,
    /// Others are in a call here.
    Others(Vec<&'a str>),
}

/// Our own call comes first: another one here could not be joined without leaving it.
fn strip_for<'a>(calls: &'a CallUiState, room_id: &'a str) -> Option<Strip<'a>> {
    if let Some(room) = calls.active_room() {
        return Some(Strip::Ours(room));
    }
    if calls.joining(room_id) {
        return Some(Strip::Ours(room_id));
    }
    if calls.has_problem(room_id) {
        return Some(Strip::Broken);
    }
    let others = calls.others_in(room_id);
    (!others.is_empty()).then_some(Strip::Others(others))
}

fn room_name(state: &AppState, room_id: &str) -> String {
    let room = state.rooms.iter().find(|room| room.id == room_id);
    room.map_or_else(|| room_id.to_owned(), |room| room.title().to_owned())
}

/// Name and picture of somebody in a call, the first part of their ID until the profile is here.
fn person(
    state: &Entity<AppState>,
    room: &RoomSummary,
    id: &str,
    cx: &mut App,
) -> (String, Option<String>) {
    state.update(cx, |state, cx| state.ensure_profile(id, cx));
    let state = state.read(cx);
    let profile = state.profile(id);
    let picture = profile.and_then(|profile| profile.avatar_url.clone());
    if room.is_direct && room.dm_user_id.as_deref() == Some(id) {
        let picture = room.partner_avatar(profile).map(str::to_owned);
        return (room.title().to_owned(), picture);
    }
    let local = id.trim_start_matches('@').split(':').next().unwrap_or(id);
    let name = profile.map_or_else(|| local.to_owned(), |profile| profile.name().to_owned());
    (name, picture)
}

/// The capsule: what is going on at its start, what a tap does at its end. All of the row is
/// one target.
fn capsule(
    tint: Hsla,
    start: AnyElement,
    line: AnyElement,
    action: SharedString,
    theme: &Theme,
) -> Stateful<Div> {
    h_flex()
        .id("call-strip")
        .flex_none()
        .w_full()
        .h(px(TOUCH_TARGET + 2.))
        .px(px(12.))
        .bg(theme.background)
        .child(
            h_flex()
                .relative()
                .w_full()
                .h(px(CAPSULE))
                .px(px(14.))
                .gap(px(8.))
                .rounded_full()
                .bg(tint.opacity(0.12))
                .border_1()
                .border_color(tint.opacity(0.25))
                .text_size(px(14.))
                .line_height(px(18.))
                .child(start)
                .child(div().flex_1().min_w_0().truncate().child(line))
                .child(
                    div()
                        .flex_none()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(tint)
                        .child(action),
                )
                .child(rounded_press_mark(
                    px(CAPSULE / 2.),
                    theme.foreground.opacity(0.08),
                )),
        )
}

/// Under the header of a chat: the call one is in, or the one others are in here. `None` when
/// there is neither.
pub fn chat_call_strip(
    state: &Entity<AppState>,
    room: &RoomSummary,
    cx: &mut App,
) -> Option<AnyElement> {
    let theme = cx.theme().clone();
    let calls = &state.read(cx).calls;
    let strip = match strip_for(calls, &room.id)? {
        Strip::Ours(call) => {
            let call = call.to_owned();
            ours(state, call, &theme, cx).into_any_element()
        }
        Strip::Broken => {
            let start = icon(Icon::Warning, px(16.))
                .filled(true)
                .color(theme.danger);
            let line = diddy_i18n::t!("The call does not work");
            capsule(
                theme.danger,
                start.into_any_element(),
                line.into_any_element(),
                diddy_i18n::t!("Show").into(),
                &theme,
            )
            .on_click(show(state, room.id.clone()))
            .into_any_element()
        }
        Strip::Others(users) => {
            let users: Vec<_> = users.into_iter().map(str::to_owned).collect();
            others(state, room, users, &theme, cx).into_any_element()
        }
    };
    Some(strip)
}

fn show(
    state: &Entity<AppState>,
    room_id: String,
) -> impl Fn(&gpui::ClickEvent, &mut gpui::Window, &mut App) + 'static {
    let state = state.clone();
    move |_, _, cx| {
        let room_id = room_id.clone();
        state.update(cx, |state, cx| state.show_call(room_id, cx));
    }
}

/// Whether the strips say that one talks while muted.
fn talks_muted(state: &AppState, cx: &App) -> bool {
    let session = state.calls.session.as_ref();
    session.is_some_and(|session| muted_hint(session, &state.calls, cx))
}

/// How our call is: what it waits for, or for how long it is up. Or that one talks while muted.
fn status(state: &AppState, talks_muted: bool) -> AnyElement {
    let session = state.calls.session.as_ref();
    let waits = if talks_muted {
        Some(muted_label())
    } else {
        session.map_or(Some(diddy_i18n::t!("Connecting\u{2026}")), |session| {
            status_label(&session.status)
        })
    };
    if let Some(waits) = waits {
        return div().truncate().child(waits).into_any_element();
    }
    let people = session
        .filter(|session| !session.direct)
        .map(|session| people_count(session.participants.iter().map(|p| p.user_id.as_str())));
    h_flex()
        .min_w_0()
        .gap(px(4.))
        .children(people.map(|people| div().min_w_0().truncate().child(people)))
        .when(session.is_some_and(|session| !session.direct), |el| {
            el.child("\u{b7}")
        })
        .child(CallClock)
        .into_any_element()
}

fn call_tint(state: &AppState, talks_muted: bool, theme: &Theme) -> Hsla {
    let session = state.calls.session.as_ref();
    if talks_muted || session.is_some_and(|session| session.status == CallStatus::Reconnecting) {
        theme.warning
    } else {
        theme.success
    }
}

fn ours(state: &Entity<AppState>, call: String, theme: &Theme, cx: &App) -> Stateful<Div> {
    let app = state.read(cx);
    let hint = talks_muted(app, cx);
    let tint = call_tint(app, hint, theme);
    let muted = app.calls.shown_audio().is_some_and(|audio| audio.muted);
    let start = icon(if muted { Icon::MicMute } else { Icon::Mic }, px(16.))
        .filled(true)
        .color(if muted && !hint {
            theme.muted_foreground
        } else {
            tint
        });
    let line = h_flex()
        .min_w_0()
        .gap(px(4.))
        .child(
            div()
                .min_w_0()
                .truncate()
                .font_weight(FontWeight::SEMIBOLD)
                .child(room_name(app, &call)),
        )
        .child(
            h_flex()
                .flex_none()
                .gap(px(4.))
                .text_color(if hint { tint } else { theme.muted_foreground })
                .child("\u{b7}")
                .child(status(app, hint)),
        );
    capsule(
        tint,
        start.into_any_element(),
        line.into_any_element(),
        diddy_i18n::t!("Return").into(),
        theme,
    )
    .on_click(show(state, call))
}

fn others(
    state: &Entity<AppState>,
    room: &RoomSummary,
    users: Vec<String>,
    theme: &Theme,
    cx: &mut App,
) -> Stateful<Div> {
    let people: Vec<_> = users
        .iter()
        .take(FACES)
        .map(|id| (id.clone(), person(state, room, id, cx)))
        .collect();
    let first = people.first().map_or("", |(_, (name, _))| name.as_str());
    let line = in_call_line(first, users.len());
    let faces = people
        .iter()
        .enumerate()
        .map(|(index, (id, (name, picture)))| {
            // A ring in the colour behind them parts the overlapping faces.
            div()
                .when(index > 0, |el| el.ml(px(-7.)))
                .p(px(1.5))
                .rounded_full()
                .bg(theme.background)
                .child(
                    Avatar::new(name.clone())
                        .seed(id.clone())
                        .place(AvatarPlace::Calls)
                        .image(picture.clone())
                        .size(px(20.)),
                )
        });
    let start = h_flex().flex_none().ml(px(-6.)).children(faces);
    let blocked = state.read(cx).calls.call_blocked_in(&room.id).is_some();
    let strip = capsule(
        theme.success,
        start.into_any_element(),
        line.into_any_element(),
        if blocked {
            diddy_i18n::t!("Show").into()
        } else {
            diddy_i18n::t!("Join").into()
        },
        theme,
    );
    let (state, room_id) = (state.clone(), room.id.clone());
    strip.on_click(move |_, _, cx| {
        if blocked {
            // The call screen says why.
            let room_id = room_id.clone();
            state.update(cx, |state, cx| state.show_call(room_id, cx));
        } else {
            start_call(&state, room_id.clone(), false, cx);
        }
    })
}

/// The running call over the lists of a phone: a tap goes back to it, and it can be muted and
/// left from there. `None` when we are in no call.
pub fn phone_call_bar(state: &Entity<AppState>, cx: &App) -> Option<AnyElement> {
    const HEIGHT: f32 = 60.;
    const BUTTON: f32 = 44.;
    let theme = cx.theme().clone();
    let app = state.read(cx);
    let room_id = app.calls.active_room()?.to_owned();
    let name = room_name(app, &room_id);
    let hint = talks_muted(app, cx);
    let tint = call_tint(app, hint, &theme);
    let muted = app.calls.shown_audio().is_some_and(|audio| audio.muted);
    let round = |id: &'static str, glyph: Icon, label: &'static str, bg: Hsla, fg: Hsla| {
        h_flex()
            .id(id)
            .relative()
            .flex_none()
            .size(px(BUTTON))
            .justify_center()
            .rounded_full()
            .bg(bg)
            .text_color(fg)
            .aria_label(label)
            .child(icon(glyph, px(20.)).filled(true))
            .child(rounded_press_mark(
                px(BUTTON / 2.),
                theme.foreground.opacity(0.14),
            ))
    };
    let mic = if muted {
        round(
            "call-bar-mic",
            Icon::MicMute,
            diddy_i18n::t!("Unmute microphone"),
            theme.foreground,
            theme.background,
        )
    } else {
        round(
            "call-bar-mic",
            Icon::Mic,
            diddy_i18n::t!("Mute microphone"),
            theme.foreground.opacity(0.1),
            theme.foreground,
        )
    };
    let mic = mic.on_click({
        let state = state.clone();
        move |_, _, cx| {
            haptic(Haptic::Selection, cx);
            press_microphone(&state, cx);
        }
    });
    let leave = round(
        "call-bar-leave",
        Icon::PhoneDown,
        diddy_i18n::t!("Leave call"),
        theme.danger,
        theme.danger_foreground,
    )
    .on_click({
        let state = state.clone();
        move |_, _, cx| run_command(&state, cx, |core| core.leave_call())
    });
    let open = v_flex()
        .id("call-bar-open")
        .relative()
        .flex_1()
        .min_w_0()
        .h_full()
        .pl(px(20.))
        .justify_center()
        .child(
            div()
                .truncate()
                .text_size(px(16.))
                .line_height(px(20.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(name),
        )
        .child(
            div()
                .text_size(px(13.))
                .line_height(px(17.))
                .text_color(tint)
                .child(status(app, hint)),
        )
        .child(rounded_press_mark(
            px(HEIGHT / 2.),
            theme.foreground.opacity(0.08),
        ))
        .on_click(show(state, room_id));
    // Rows lie under it, so its colour is a solid one.
    let surface = theme.menu.blend(tint.opacity(0.1));
    let bar = h_flex()
        .flex_none()
        .h(px(HEIGHT))
        .mx(px(12.))
        .mb(px(8.))
        .pr(px(8.))
        .gap(px(8.))
        .rounded_full()
        .bg(surface)
        .border_1()
        .border_color(tint.opacity(0.25))
        .shadow(theme.shadow_2())
        .occlude()
        .child(open)
        .child(mic)
        .child(leave);
    Some(bar.into_any_element())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::call_state::tests::session;
    use diddy_core::{CallEndReason, CallEvent};

    const HERE: &str = "!here:x";

    fn listed(calls: &mut CallUiState, room_id: &str, people: &[&str]) {
        calls.apply(CallEvent::RoomCall {
            room_id: room_id.into(),
            participants: people.iter().map(|id| (*id).to_owned()).collect(),
        });
    }

    #[test]
    fn a_chat_says_who_is_in_its_call() {
        let mut calls = CallUiState::default();
        assert_eq!(strip_for(&calls, HERE), None);
        listed(&mut calls, "!other:x", &["@mia:x"]);
        assert_eq!(strip_for(&calls, HERE), None);
        listed(&mut calls, HERE, &["@mia:x", "@noah:x", "@mia:x"]);
        let both = Strip::Others(vec!["@mia:x", "@noah:x"]);
        assert_eq!(strip_for(&calls, HERE), Some(both));
    }

    #[test]
    fn our_call_shows_in_every_chat_and_before_that_of_others() {
        let mut calls = CallUiState::default();
        listed(&mut calls, HERE, &["@mia:x"]);
        let call = session("!other:x", CallStatus::Connected);
        calls.apply(CallEvent::Session(Some(call)));
        assert_eq!(strip_for(&calls, HERE), Some(Strip::Ours("!other:x")));
    }

    #[test]
    fn a_failure_shows_where_it_happened() {
        let mut calls = CallUiState::default();
        calls.start_join(HERE);
        assert_eq!(strip_for(&calls, HERE), Some(Strip::Ours(HERE)));
        calls.join_finished(HERE, Some("no".into()));
        assert_eq!(strip_for(&calls, HERE), Some(Strip::Broken));
        assert_eq!(strip_for(&calls, "!other:x"), None);
        calls.dismiss(HERE);
        let lost = CallStatus::Ended(CallEndReason::ConnectionLost);
        calls.apply(CallEvent::Session(Some(session(HERE, lost))));
        assert_eq!(strip_for(&calls, HERE), Some(Strip::Broken));
    }
}
