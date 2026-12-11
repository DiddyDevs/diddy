//! Push to talk (#84): wires [`crate::push_to_talk_model`] to the keys and to
//! the call we are in.
//!
//! The key is read in two ways. In the window, the workspace passes on its
//! key events. In the background the system reports it through
//! `global-hotkey`, registered only while push to talk is on in a call
//! (Windows, macOS and Linux on X11; Wayland has no global keys for apps, so
//! there push to talk works while a Diddy window has focus).

use std::time::Instant;

use diddy_core::CallAudio;
use diddy_core::settings::InputMode;
use global_hotkey::hotkey::HotKey;
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use gpui::{
    App, AppContext as _, BorrowAppContext as _, Global, KeyDownEvent, KeyUpEvent,
    ModifiersChangedEvent,
};

use crate::audio::{AppSound, Audio};
use crate::push_to_talk_model::{Hotkey, PushToTalk, Source, Step, parse_hotkey, should_send_mic};
use crate::settings;
use crate::state::AppState;

#[derive(Default)]
struct PushToTalkUi {
    machine: PushToTalk,
    /// The key while push to talk is on in the call we are in.
    active: Option<Hotkey>,
    /// Made on first use; `None` after it failed (Wayland without X).
    manager: Option<GlobalHotKeyManager>,
    manager_failed: bool,
    registered: Option<HotKey>,
    /// The last microphone state we asked for (muted) and when.
    last_sent: Option<(bool, Instant)>,
}

impl Global for PushToTalkUi {}

/// Call once, after the app state exists.
pub(crate) fn init(cx: &mut App) {
    cx.set_global(PushToTalkUi::default());
    let (sender, receiver) = async_channel::unbounded();
    GlobalHotKeyEvent::set_event_handler(Some(move |event: GlobalHotKeyEvent| {
        let _ = sender.try_send(event);
    }));
    cx.spawn(async move |cx| {
        while let Ok(event) = receiver.recv().await {
            cx.update(|cx| system_key(event, cx));
        }
    })
    .detach();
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
    let audio = AppState::global(cx).read(cx).calls.live_audio();
    let wanted = (settings.input_mode == InputMode::PushToTalk)
        .then(|| parse_hotkey(&settings.push_to_talk_key))
        .flatten()
        .filter(|_| audio.is_some());
    let steps = cx.update_global::<PushToTalkUi, _>(|ui, _| {
        let mut steps = Vec::new();
        if ui.active != wanted {
            steps.push(ui.machine.reset());
            ui.active = wanted.clone();
            ui.last_sent = None;
            ui.register(wanted.as_ref().and_then(Hotkey::system_hotkey));
        }
        if ui.active.is_some()
            && let Some(audio) = audio
        {
            steps.push(ui.machine.set_full_muted(audio.deafened, delay));
        }
        steps
    });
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

    /// Registers `hotkey` with the system in place of the one before.
    fn register(&mut self, hotkey: Option<HotKey>) {
        if self.registered == hotkey {
            return;
        }
        if let (Some(old), Some(manager)) = (self.registered.take(), &self.manager)
            && let Err(err) = manager.unregister(old)
        {
            tracing::warn!("releasing the push-to-talk key failed: {err}");
        }
        let Some(hotkey) = hotkey else {
            return;
        };
        if self.manager.is_none() && !self.manager_failed {
            match GlobalHotKeyManager::new() {
                Ok(manager) => self.manager = Some(manager),
                Err(err) => {
                    self.manager_failed = true;
                    tracing::info!("push to talk works only while Diddy has focus here: {err}");
                }
            }
        }
        let Some(manager) = &self.manager else {
            return;
        };
        match manager.register(hotkey) {
            Ok(()) => self.registered = Some(hotkey),
            Err(err) => {
                tracing::warn!("the push-to-talk key could not be read in the background: {err}")
            }
        }
    }
}

/// Whether a call we join starts with the microphone closed for push to
/// talk.
pub(crate) fn starts_closed(cx: &App) -> bool {
    let settings = settings::current(cx);
    settings.input_mode == InputMode::PushToTalk
        && parse_hotkey(&settings.push_to_talk_key).is_some()
}

fn held(source: Source, down: bool, cx: &mut App) {
    let delay = settings::current(cx).push_to_talk_release_ms;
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

fn system_key(event: GlobalHotKeyEvent, cx: &mut App) {
    let ours = cx
        .try_global::<PushToTalkUi>()
        .and_then(|ui| ui.registered)
        .is_some_and(|hotkey| hotkey.id() == event.id());
    if ours {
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
    let future = AppState::global(cx).read(cx).core().set_call_muted(muted);
    cx.background_spawn(async move {
        if let Err(err) = future.await {
            tracing::warn!("push to talk could not switch the microphone: {err:#}");
        }
    })
    .detach();
}
