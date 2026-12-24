//! Thin glue of "Phone as camera & mic" (#90): keeps the call in step with
//! the phone and passes the call bar's presses on to it. The rules are in
//! [`crate::companion_model`].

use anyhow::Result;
use gpui::{App, BorrowAppContext as _, Global};

use crate::companion_model::{Action, Follow};
use crate::push_to_talk;
use crate::state::AppState;

#[derive(Default)]
struct CompanionUi(Follow);

impl Global for CompanionUi {}

/// Call once, after the app state exists.
pub(crate) fn init(cx: &mut App) {
    cx.set_global(CompanionUi::default());
    let state = AppState::global(cx);
    cx.observe(&state, |_, cx| sync(cx)).detach();
}

fn sync(cx: &mut App) {
    let key_decides = push_to_talk::starts_closed(cx);
    let actions = cx.update_global::<CompanionUi, _>(|ui, cx| {
        let calls = &AppState::global(cx).read(cx).calls;
        let session = calls.session.as_ref().filter(|_| {
            // Not for a call that just ended.
            calls.active_room().is_some()
        });
        ui.0.step(calls.companion.as_ref(), session, key_decides)
    });
    for action in actions {
        run(action, cx);
    }
}

/// A button here switches the connected phone's microphone or camera.
pub(crate) fn switch(microphone: Option<bool>, camera: Option<bool>, cx: &mut App) {
    cx.default_global::<CompanionUi>()
        .0
        .pressed(microphone, camera);
    let core = AppState::global(cx).read(cx).core();
    core.switch_companion(microphone, camera);
}

fn run(action: Action, cx: &mut App) {
    let core = AppState::global(cx).read(cx).core().clone();
    let command = match action {
        Action::OwnMicrophone(on) => core.set_call_muted(!on),
        Action::OwnCamera(on) => core.set_call_camera(on),
        Action::PhoneMicrophone(on) => {
            core.switch_companion(Some(on), None);
            return;
        }
        Action::Silence(member_id) => core.set_call_participant_volume(member_id, false, 0.),
    };
    crate::spawn_request(cx, async move {
        let result: Result<()> = command.await;
        if let Err(err) = result {
            tracing::warn!("the call could not follow the phone: {err:#}");
        }
    })
    .detach();
}
