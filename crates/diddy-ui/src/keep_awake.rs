//! A call keeps the computer from sleeping, and the display from going dark while there is
//! something on it to watch: who only listens or watches touches neither mouse nor keyboard.
//! On a phone the app for its system keeps the screen on, and the rest is the system's.

use std::time::Duration;

use gpui::{App, AppContext as _, Global, Task};

use crate::call_state::CallUiState;
use crate::native;
use crate::state::AppState;

/// What the system shows as the reason it stays awake.
const REASON: &str = "A Diddy call is running";
/// A video not asked for this long is not on screen any more. What is on screen asks for frames
/// about every second (see `views::call`), so this only has to be well above that.
const LOOKED_WITHIN: Duration = Duration::from_secs(15);
/// How often a call is looked at again: a video that goes off screen says nothing.
const LOOK_EVERY: Duration = Duration::from_secs(10);

/// What has to stay awake.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Awake {
    computer: bool,
    screen: bool,
}

/// What the calls as they are have to keep awake. `watched`: a video of somebody else is on
/// screen.
fn awake(calls: &CallUiState, watched: bool) -> Awake {
    let in_call = calls.active_room().is_some();
    let sharing = calls.session.as_ref().is_some_and(|s| s.screen_sharing);
    // This phone is the camera of a computer, which goes by its screen.
    let filming = calls
        .phone_role
        .work
        .as_ref()
        .is_some_and(|work| !work.waiting && work.sends.camera);
    Awake {
        computer: in_call,
        screen: (in_call && (watched || sharing)) || filming,
    }
}

/// Whether a video of somebody else is on screen.
fn watched(calls: &CallUiState) -> bool {
    calls.session.as_ref().is_some_and(|session| {
        session
            .video
            .iter()
            .any(|video| !video.is_local && video.slot.looked_at_within(LOOKED_WITHIN))
    })
}

#[derive(Default)]
struct KeepAwake {
    /// Holds the computer awake until dropped.
    computer: Option<Task<()>>,
    /// The same for the display.
    screen: Option<Task<()>>,
    /// Looks again every [`LOOK_EVERY`] during a call.
    looking: Option<Task<()>>,
}

impl Global for KeepAwake {}

pub(crate) fn init(cx: &mut App) {
    let state = AppState::global(cx);
    cx.observe(&state, |_, cx| look(cx)).detach();
}

/// Holds and lets go of what the calls as they are ask for.
fn look(cx: &mut App) {
    let calls = &AppState::global(cx).read(cx).calls;
    let wanted = awake(calls, watched(calls));
    let native = native::native(cx);
    let mut held = std::mem::take(cx.default_global::<KeepAwake>());

    // A phone's system keeps an app in a call running by itself.
    let computer = wanted.computer && native.is_none();
    if computer != held.computer.is_some() {
        held.computer = computer.then(|| keep_computer_awake(cx));
    }
    if wanted.screen != held.screen.is_some() {
        if let Some(native) = native {
            (native.keep_screen_on)(wanted.screen);
            held.screen = wanted.screen.then(|| Task::ready(()));
        } else {
            held.screen = wanted.screen.then(|| keep_screen_on(cx));
        }
    }
    if !wanted.computer && !wanted.screen {
        held.looking = None;
    } else if held.looking.is_none() {
        held.looking = Some(cx.spawn(async move |cx| {
            loop {
                cx.background_executor().timer(LOOK_EVERY).await;
                cx.update(look);
            }
        }));
    }

    cx.set_global(held);
}

/// Keeps the computer awake for as long as the task lives. A refusal is not asked again before
/// the next call.
fn keep_computer_awake(cx: &mut App) -> Task<()> {
    let guard = cx.prevent_idle_sleep(REASON);
    cx.spawn(async move |_| match guard.await {
        Ok(_guard) => std::future::pending::<()>().await,
        Err(err) => tracing::info!("the computer may sleep during the call: {err:#}"),
    })
}

/// The same for the display.
fn keep_screen_on(cx: &mut App) -> Task<()> {
    let asked = cx.background_spawn(async { diddy_idle::keep_screen_on(REASON) });
    cx.spawn(async move |_| match asked.await {
        Ok(_guard) => std::future::pending::<()>().await,
        Err(err) => tracing::info!("the display may go dark during the call: {err}"),
    })
}

#[cfg(test)]
mod tests {
    use diddy_core::companion::CompanionMedia;
    use diddy_core::companion_phone::WorkView;
    use diddy_core::{
        CallEndReason, CallEvent, CallStatus, Drawn, FrameSlot, VideoSource, VideoStream,
    };

    use super::*;
    use crate::call_state::tests::session;

    const ROOM: &str = "!call:x";

    fn in_call(status: CallStatus) -> CallUiState {
        let mut calls = CallUiState::default();
        calls.apply(CallEvent::Session(Some(session(ROOM, status))));
        calls
    }

    fn held(computer: bool, screen: bool) -> Awake {
        Awake { computer, screen }
    }

    #[test]
    fn a_call_keeps_the_computer_awake_and_the_screen_only_for_something_to_see() {
        assert_eq!(awake(&CallUiState::default(), false), held(false, false));
        for status in [
            CallStatus::Connecting,
            CallStatus::Connected,
            CallStatus::Reconnecting,
        ] {
            // Voice only, and video that is not on screen.
            let calls = in_call(status);
            assert_eq!(awake(&calls, false), held(true, false));
            assert_eq!(awake(&calls, true), held(true, true));
        }
        let mut sharing = in_call(CallStatus::Connected);
        if let Some(session) = &mut sharing.session {
            session.screen_sharing = true;
        }
        assert_eq!(awake(&sharing, false), held(true, true));
        // The message that a call broke off may stay for long.
        let ended = in_call(CallStatus::Ended(CallEndReason::ConnectionLost));
        assert!(ended.session.is_some());
        assert_eq!(awake(&ended, false), held(false, false));
    }

    #[test]
    fn a_phone_that_is_the_camera_keeps_its_screen_on_once_it_sends() {
        let camera = CompanionMedia {
            camera: true,
            ..CompanionMedia::default()
        };
        let microphone = CompanionMedia {
            microphone: true,
            ..CompanionMedia::default()
        };
        let phone = |waiting, sends| {
            let mut calls = in_call(CallStatus::Connected);
            calls.phone_role.work = Some(WorkView {
                room_id: ROOM.to_owned(),
                room_name: "Call".to_owned(),
                waiting,
                sends,
            });
            awake(&calls, false).screen
        };
        assert!(!phone(true, camera));
        assert!(phone(false, camera));
        assert!(!phone(false, microphone));
    }

    #[test]
    fn only_a_video_of_somebody_else_that_is_drawn_is_watched() {
        let tile = Drawn {
            width: 400,
            height: 225,
            fills: false,
        };
        let stream = |is_local| VideoStream {
            member_id: "member".to_owned(),
            user_id: "@ava:x".to_owned(),
            source: VideoSource::ScreenShare,
            slot: FrameSlot::new(),
            is_local,
        };
        let (own, theirs) = (stream(true), stream(false));
        let mut calls = in_call(CallStatus::Connected);
        if let Some(session) = &mut calls.session {
            session.video = vec![own.clone(), theirs.clone()];
        }
        assert!(!watched(&calls));
        own.slot.request(tile);
        assert!(!watched(&calls));
        theirs.slot.request(tile);
        assert!(watched(&calls));
        theirs.slot.release();
        assert!(!watched(&calls));
    }
}
