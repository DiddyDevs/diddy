//! Soundboard keys (#299): wires [`crate::soundboard_hotkeys_model`] to the
//! keys and to the call we are in.
//!
//! A clip's key is read in two ways. In the window, the root view passes on
//! its key events. In the background the system reports it through
//! [`crate::system_hotkeys`], registered only while we are in a call and
//! "Also in the background" is on. Outside a call the keys do nothing and
//! are not taken from anything.

use diddy_core::settings::{InputMode, Settings};
use global_hotkey::{GlobalHotKeyEvent, HotKeyState};
use gpui::{App, AppContext as _, BorrowAppContext as _, Global, KeyDownEvent, Window};

use crate::audio::{Audio, ClipId, clip_audio};
use crate::push_to_talk_model::parse_hotkey;
use crate::settings;
use crate::soundboard_hotkeys_model::{Binding, Rivals, bindings, global_bindings, pick_clip};
use crate::state::AppState;
use crate::system_hotkeys::{self, Owner};

#[derive(Default)]
struct SoundboardHotkeys {
    /// The keys of the library, in its order.
    bindings: Vec<Binding>,
    /// What the system was asked for: the id of each key and its clip.
    global: Vec<(u32, ClipId)>,
    /// The settings are waiting for a key to record: it is no clip's.
    recording: bool,
    /// A clip is being handed to the call.
    busy: bool,
}

impl Global for SoundboardHotkeys {}

/// Call once, after the app state and the audio exist.
pub(crate) fn init(cx: &mut App) {
    cx.set_global(SoundboardHotkeys::default());
    let state = AppState::global(cx);
    cx.observe(&state, |_, cx| sync(cx)).detach();
    cx.observe(&settings::store(cx), |_, cx| sync(cx)).detach();
    cx.observe_global::<Audio>(reload).detach();
    reload(cx);
}

/// What the keys of the clips can clash with, from the settings.
pub(crate) fn rivals(settings: &Settings) -> Rivals {
    Rivals {
        agent_voice: (settings.agent_voice_enabled && settings.agent_voice_detect)
            .then(|| parse_hotkey(&settings.agent_voice_hotkey))
            .flatten(),
        push_to_talk: (settings.input_mode == InputMode::PushToTalk)
            .then(|| parse_hotkey(&settings.push_to_talk_key))
            .flatten(),
        mac: cfg!(target_os = "macos"),
        background: settings.soundboard_hotkeys_background,
    }
}

/// The settings are recording a key: no clip plays from it meanwhile.
pub(crate) fn set_recording(recording: bool, cx: &mut App) {
    if cx.has_global::<SoundboardHotkeys>() {
        cx.update_global::<SoundboardHotkeys, _>(|hotkeys, _| hotkeys.recording = recording);
    }
}

/// Reads the keys of the library again.
fn reload(cx: &mut App) {
    let Some(audio) = cx.try_global::<Audio>() else {
        return;
    };
    let library = audio.soundboard.clone();
    let list = cx.background_spawn(async move { library.list() });
    cx.spawn(async move |cx| match list.await {
        Ok(clips) => {
            let found = bindings(clips.iter().map(|clip| (clip.id, clip.hotkey.as_deref())));
            cx.update(|cx| {
                cx.update_global::<SoundboardHotkeys, _>(|hotkeys, _| hotkeys.bindings = found);
                sync(cx);
            });
        }
        Err(err) => tracing::warn!("the soundboard's keys could not be read: {err:#}"),
    })
    .detach();
}

/// Follows the settings, the call and the library: the keys are taken from
/// the system while we are in a call and the user wants them in the
/// background.
fn sync(cx: &mut App) {
    let settings = settings::current(cx);
    let in_call = AppState::global(cx).read(cx).calls.live_audio().is_some();
    let wanted: Vec<Binding> = if in_call && settings.soundboard_hotkeys_background {
        let hotkeys = cx.global::<SoundboardHotkeys>();
        global_bindings(&hotkeys.bindings, &rivals(&settings))
    } else {
        Vec::new()
    };
    let keys: Vec<_> = wanted
        .iter()
        .filter_map(|binding| Some((binding.hotkey.system_hotkey()?, binding.id)))
        .collect();
    cx.update_global::<SoundboardHotkeys, _>(|hotkeys, _| {
        hotkeys.global = keys.iter().map(|(key, id)| (key.id(), *id)).collect();
    });
    system_hotkeys::set(
        Owner::Soundboard,
        keys.into_iter().map(|(key, _)| key).collect(),
        cx,
    );
}

/// A key press in a Diddy window. Returns whether a clip took it, in which
/// case the key goes no further.
pub(crate) fn key_down(event: &KeyDownEvent, window: &Window, cx: &mut App) -> bool {
    if event.is_held || !cx.has_global::<SoundboardHotkeys>() {
        return false;
    }
    if cx.global::<SoundboardHotkeys>().recording
        || AppState::global(cx).read(cx).calls.live_audio().is_none()
    {
        return false;
    }
    let typing = window
        .context_stack()
        .iter()
        .any(|context| context.contains("TextInput"));
    let keystroke = &event.keystroke;
    let clip = pick_clip(
        &cx.global::<SoundboardHotkeys>().bindings,
        &keystroke.key,
        &keystroke.modifiers,
        typing,
        cfg!(target_os = "macos"),
    );
    match clip {
        Some(id) => {
            play(id, cx);
            true
        }
        None => false,
    }
}

/// A key of the system, pressed or let go of; ours if a clip asked for it.
pub(crate) fn system_key(event: &GlobalHotKeyEvent, cx: &mut App) {
    if event.state() != HotKeyState::Pressed
        || !system_hotkeys::owns(Owner::Soundboard, event.id(), cx)
    {
        return;
    }
    let hotkeys = cx.global::<SoundboardHotkeys>();
    if hotkeys.recording {
        return;
    }
    let clip = hotkeys
        .global
        .iter()
        .find(|(id, _)| *id == event.id())
        .map(|(_, clip)| *clip);
    if let Some(clip) = clip {
        play(clip, cx);
    }
}

/// Plays `id` into the call and to us, unless a clip is on its way already.
/// The call refuses one that comes too soon after the last (or while
/// deafened); that is only logged, as a key has no place to say so.
fn play(id: ClipId, cx: &mut App) {
    let hotkeys = cx.global::<SoundboardHotkeys>();
    if hotkeys.busy {
        return;
    }
    cx.update_global::<SoundboardHotkeys, _>(|hotkeys, _| hotkeys.busy = true);
    let library = cx.global::<Audio>().soundboard.clone();
    let volume = settings::current(cx).sound_volume;
    let core = AppState::global(cx).read(cx).core().clone();
    let decoded = cx.background_spawn(async move { clip_audio(&library, id, volume) });
    cx.spawn(async move |cx| {
        let result = match decoded.await {
            Ok(clip) => core.play_soundboard_clip(clip).await,
            Err(err) => Err(err),
        };
        if let Err(err) = result {
            tracing::info!("a soundboard key did not play: {err:#}");
        }
        cx.update(|cx| cx.update_global::<SoundboardHotkeys, _>(|hotkeys, _| hotkeys.busy = false));
    })
    .detach();
}
