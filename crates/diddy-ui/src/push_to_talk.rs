//! Push to talk (#84): wires [`crate::push_to_talk_model`] to the keys and to
//! the call we are in.
//!
//! The key is read in two ways. In the window, the workspace passes on its
//! key events. In the background the system reports it through
//! `global-hotkey` (see [`crate::system_hotkeys`]), registered only while push
//! to talk is on in a call (Windows, macOS and Linux on X11; Wayland has no
//! global keys for apps, so there push to talk works while a Diddy window has
//! focus).

use web_time::Instant;

use diddy_core::CallAudio;
use diddy_core::settings::{InputMode, Settings};
use global_hotkey::{GlobalHotKeyEvent, HotKeyState};
use gpui::{App, BorrowAppContext as _, Global, KeyDownEvent, KeyUpEvent, ModifiersChangedEvent};

use crate::audio::{AppSound, Audio};
use crate::push_to_talk_model::{Hotkey, PushToTalk, Source, Step, parse_hotkey, should_send_mic};
use crate::settings;
use crate::state::AppState;
use crate::system_hotkeys::{self, Owner};

#[derive(Default)]
struct PushToTalkUi {
    machine: PushToTalk,
    /// The key while push to talk is on in the call we are in.
    active: Option<Hotkey>,
    /// The last microphone state we asked for (muted) and when.
    last_sent: Option<(bool, Instant)>,
}

impl Global for PushToTalkUi {}

/// Call once, after the app state exists.
pub(crate) fn init(cx: &mut App) {
    cx.set_global(PushToTalkUi::default());
    let state = AppState::global(cx);
    cx.observe(&state, |_, cx| sync(cx)).detach();
    cx.observe(&settings::store(cx), |_, cx| sync(cx)).detach();
}

/// Follows the settings and the call: on in a call with push to talk and a
/// key, off otherwise. While on, the microphone is open only while the key
/// is held, whatever the microphone button did.
fn sync(cx: &mut App) {
    let settings = settings::current(cx);
    let delay = settings.push_to_talk_release_ms;
    // The key works the phone's microphone while that is the one in use.
    let audio = AppState::global(cx).read(cx).calls.shown_audio();
    let wanted = wants_key(&settings, cx)
        .then(|| parse_hotkey(&settings.push_to_talk_key))
        .flatten()
        .filter(|_| audio.is_some());
    let steps = cx.update_global::<PushToTalkUi, _>(|ui, _| {
        let mut steps = Vec::new();
        if ui.active != wanted {
            steps.push(ui.machine.reset());
            ui.active = wanted.clone();
            ui.last_sent = None;
        }
        if ui.active.is_some()
            && let Some(audio) = audio
        {
            steps.push(ui.machine.set_full_muted(audio.deafened, delay));
        }
        steps
    });
    system_hotkeys::set(
        Owner::PushToTalk,
        wanted
            .and_then(|hotkey| hotkey.system_hotkey())
            .into_iter()
            .collect(),
        cx,
    );
    for step in steps {
        apply(step, cx);
    }
    let resend = cx.global::<PushToTalkUi>().out_of_step(audio);
    if let Some(muted) = resend {
        set_muted(muted, cx);
    }
}

impl PushToTalkUi {
    /// The microphone state to send again while the call reports another.
    fn out_of_step(&self, audio: Option<CallAudio>) -> Option<bool> {
        let audio = audio.filter(|_| self.active.is_some())?;
        let wanted_muted = !self.machine.is_open();
        let (last, since) = match self.last_sent {
            Some((muted, at)) => (Some(muted), Some(at.elapsed())),
            None => (None, None),
        };
        should_send_mic(wanted_muted, audio.muted, last, since).then_some(wanted_muted)
    }
}

/// Whether the microphone waits for a key. Never on a phone: the choice may have come from a
/// computer with the other settings, and nothing on the phone could open the microphone.
fn wants_key(settings: &Settings, cx: &App) -> bool {
    settings.input_mode == InputMode::PushToTalk && crate::native::native(cx).is_none()
}

/// Whether a call we join starts with the microphone closed for push to
/// talk.
pub(crate) fn starts_closed(cx: &App) -> bool {
    let settings = settings::current(cx);
    wants_key(&settings, cx) && parse_hotkey(&settings.push_to_talk_key).is_some()
}

fn held(source: Source, down: bool, cx: &mut App) {
    let delay = settings::get(cx).push_to_talk_release_ms;
    let step = cx.update_global::<PushToTalkUi, _>(|ui, _| {
        if ui.active.is_some() {
            ui.machine.set_held(source, down, delay)
        } else {
            Step::Nothing
        }
    });
    apply(step, cx);
}

fn active_key(cx: &App) -> Option<Hotkey> {
    cx.try_global::<PushToTalkUi>()
        .and_then(|ui| ui.active.clone())
}

/// Whether `key` is what the user holds to talk in the call at the moment.
pub(crate) fn uses_key(key: &str, cx: &App) -> bool {
    active_key(cx).is_some_and(|hotkey| hotkey.is_released_by(key))
}

/// A key press in a Diddy window; `typing` while a text field has focus.
pub(crate) fn key_down(event: &KeyDownEvent, typing: bool, cx: &mut App) {
    if event.is_held {
        return;
    }
    let Some(hotkey) = active_key(cx) else {
        return;
    };
    let keystroke = &event.keystroke;
    if hotkey.is_pressed_by(&keystroke.key, &keystroke.modifiers) && hotkey.counts_in_window(typing)
    {
        held(Source::Window, true, cx);
    }
}

/// A key let go of in a Diddy window.
pub(crate) fn key_up(event: &KeyUpEvent, cx: &mut App) {
    if active_key(cx).is_some_and(|hotkey| hotkey.is_released_by(&event.keystroke.key)) {
        held(Source::Window, false, cx);
    }
}

/// A modifier pressed or let go of in a Diddy window.
pub(crate) fn modifiers_changed(event: &ModifiersChangedEvent, cx: &mut App) {
    if active_key(cx).is_some_and(|hotkey| hotkey.is_released_by_modifiers(&event.modifiers)) {
        held(Source::Window, false, cx);
    }
}

/// The window lost focus: its key-up would never arrive.
pub(crate) fn window_deactivated(cx: &mut App) {
    if active_key(cx).is_some() {
        held(Source::Window, false, cx);
    }
}

/// A key of the system, pressed or let go of; ours if push to talk asked for it.
pub(crate) fn system_key(event: &GlobalHotKeyEvent, cx: &mut App) {
    if system_hotkeys::owns(Owner::PushToTalk, event.id(), cx) {
        held(Source::System, event.state() == HotKeyState::Pressed, cx);
    }
}

fn apply(step: Step, cx: &mut App) {
    match step {
        Step::Nothing => {}
        Step::Open | Step::Close => {
            let open = step == Step::Open;
            set_muted(!open, cx);
            if let Some(audio) = cx.try_global::<Audio>() {
                audio.player.play(if open {
                    AppSound::PushToTalkOn
                } else {
                    AppSound::PushToTalkOff
                });
            }
        }
        Step::CloseAfter { generation, delay } => {
            let timer = cx.background_executor().timer(delay);
            cx.spawn(async move |cx| {
                timer.await;
                cx.update(|cx| {
                    let step = cx.update_global::<PushToTalkUi, _>(|ui, _| {
                        ui.machine.release_elapsed(generation)
                    });
                    apply(step, cx);
                });
            })
            .detach();
        }
    }
}

fn set_muted(muted: bool, cx: &mut App) {
    if cx.has_global::<PushToTalkUi>() {
        cx.update_global::<PushToTalkUi, _>(|ui, _| ui.last_sent = Some((muted, Instant::now())));
    }
    let state = AppState::global(cx).read(cx);
    if state.calls.phone_microphone().is_some() {
        crate::companion::switch(Some(!muted), None, cx);
        return;
    }
    let future = state.core().set_call_muted(muted);
    crate::spawn_request(cx, async move {
        if let Err(err) = future.await {
            tracing::warn!("push to talk could not switch the microphone: {err:#}");
        }
    })
    .detach();
}
