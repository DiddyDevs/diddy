//! Dictation is local to the current account and call. No listener or key
//! registration exists until the user opts in.
use std::collections::{BTreeSet, HashMap};
use web_time::Duration;

use diddy_core::retention::now_ms;
use diddy_core::{
    CallAudio, CallParticipant, Core,
    settings::{AgentMute, Settings},
};
use global_hotkey::{GlobalHotKeyEvent, HotKeyState};
use gpui::{
    App, BorrowAppContext as _, Global, KeyDownEvent, KeyUpEvent, ModifiersChangedEvent, Task,
};

use crate::{
    push_to_talk_model::{Hotkey, Source},
    settings,
    state::AppState,
    system_hotkeys::{self, Owner},
};

const MAX_MS: u64 = 300_000;
const RELEASE_MS: u64 = 350;

pub(crate) fn clashes(s: &Settings) -> bool {
    let rivals = crate::soundboard_hotkeys::rivals(s);
    rivals.agent_voice.is_some() && rivals.agent_voice == rivals.push_to_talk
}

#[derive(Default)]
struct Inputs {
    window: bool,
    system: bool,
    hotkey: bool,
    external: bool,
}

impl Inputs {
    fn key(&mut self, source: Source, down: bool, toggle: bool) {
        let was = self.window || self.system;
        match source {
            Source::Window => self.window = down,
            Source::System => self.system = down,
        }
        let held = self.window || self.system;
        if !toggle {
            self.hotkey = held;
        } else if held && !was {
            self.hotkey = !self.hotkey;
        }
    }

    fn command(&mut self, command: Option<&str>) {
        match command {
            Some("start") => self.external = true,
            Some("stop") => self.external = false,
            Some("toggle") => self.external = !self.external,
            _ => {}
        }
    }

    fn wanted(&self) -> bool {
        self.external || self.hotkey
    }
}

type Devices = BTreeSet<(String, String)>;

#[derive(Default)]
struct Voice {
    call: Option<Session>,
    recording: bool,
}
impl Global for Voice {}

struct Session {
    core: Core,
    room: String,
    key: Option<Hotkey>,
    toggle: bool,
    background: bool,
    share: bool,
    mute: AgentMute,
    inputs: Inputs,
    active: bool,
    mask: CallAudio,
    devices: Devices,
    sent: Devices,
    last_ts: u64,
    remote: HashMap<String, (u64, Option<Task<()>>)>,
    _listener: Task<()>,
    release: Option<Task<()>>,
    timeout: Option<Task<()>>,
}

fn mask(active: bool, mute: AgentMute) -> CallAudio {
    CallAudio {
        muted: active && mute != AgentMute::Off,
        deafened: active && mute == AgentMute::FullMute,
    }
}

fn remaining(ts: u64, now: u64) -> u64 {
    ts.saturating_add(MAX_MS).saturating_sub(now)
}

fn accept(ts: u64, last: u64, now: u64) -> bool {
    ts > last && ts <= now.saturating_add(30_000) && remaining(ts, now) > 0
}

impl Session {
    fn apply(&mut self) {
        let audio = mask(self.active, self.mute);
        if audio != self.mask {
            self.core.set_agent_audio(&self.room, audio);
            self.mask = audio;
        }
        let sharing = self.active && self.share;
        let targets = if sharing {
            self.devices
                .difference(&self.sent)
                .cloned()
                .collect::<Vec<_>>()
        } else {
            self.sent.iter().cloned().collect()
        };
        if !targets.is_empty() {
            self.last_ts = now_ms().max(self.last_ts + 1);
            self.core
                .share_agent_voice(self.room.clone(), targets, sharing, self.last_ts);
        }
        if sharing {
            self.sent.clone_from(&self.devices);
        } else {
            self.sent.clear();
        }
    }

    fn stop(&mut self, cx: &mut App) {
        self.inputs = Inputs::default();
        self.active = false;
        self.release = None;
        self.timeout = None;
        self.apply();
        cx.refresh_windows();
    }

    fn update(&mut self, cx: &mut App) {
        if self.inputs.wanted() {
            self.release = None;
            if !self.active {
                self.active = true;
                self.timeout = Some(stop_after(MAX_MS, cx));
                cx.refresh_windows();
            }
        } else if self.active && self.release.is_none() {
            self.release = Some(stop_after(RELEASE_MS, cx));
        }
        self.apply();
    }
}

fn stop_after(ms: u64, cx: &mut App) -> Task<()> {
    let timer = cx.background_executor().timer(Duration::from_millis(ms));
    cx.spawn(async move |cx| {
        timer.await;
        cx.update(|cx| change(cx, |call, cx| call.stop(cx)));
    })
}

fn change(cx: &mut App, f: impl FnOnce(&mut Session, &mut App)) {
    cx.update_global::<Voice, _>(|ui, cx| {
        if let Some(call) = &mut ui.call {
            f(call, cx);
        }
    });
}

pub(crate) fn init(cx: &mut App) {
    cx.set_global(Voice::default());
    cx.observe(&AppState::global(cx), |_, cx| sync(cx)).detach();
    cx.observe(&settings::store(cx), |_, cx| sync(cx)).detach();
}

fn sync(cx: &mut App) {
    let store = settings::store(cx);
    let s = store.read(cx).settings();
    if !s.agent_voice_enabled && cx.global::<Voice>().call.is_none() {
        return;
    }
    let state = AppState::global(cx);
    let state = state.read(cx);
    let live = state
        .calls
        .session
        .as_ref()
        .filter(|_| s.agent_voice_enabled && state.calls.live_audio().is_some());
    let core = state.core().clone();
    let key = if live.is_some() && !clashes(s) {
        crate::soundboard_hotkeys::rivals(s).agent_voice
    } else {
        None
    };
    let system = key
        .as_ref()
        .filter(|_| s.agent_voice_background)
        .and_then(Hotkey::system_hotkey);
    let room = live.map(|view| view.room_id.clone());
    let devices: Devices = live
        .into_iter()
        .flat_map(|v| &v.participants)
        .filter(|p| !p.is_local)
        .filter_map(|p| Some((p.user_id.clone(), p.device_id.clone()?)))
        .collect();
    let toggle = s.agent_voice_toggle;
    let background = s.agent_voice_background;
    let mute = s.agent_voice_mute;
    let share = s.agent_voice_show_others;
    system_hotkeys::set(Owner::AgentVoice, system.into_iter().collect(), cx);
    cx.update_global::<Voice, _>(|ui, cx| {
        if ui.call.as_ref().is_some_and(|c| {
            Some(&c.room) != room.as_ref() || c.core.account_id() != core.account_id()
        }) && let Some(mut old) = ui.call.take()
        {
            old.stop(cx);
        }
        let Some(room) = room else { return };
        let call = ui.call.get_or_insert_with(|| {
            let rx = core.agent_voice(room.clone());
            let listener = cx.spawn(async move |cx| {
                while let Ok(event) = rx.recv().await {
                    cx.update(|cx| {
                        change(cx, |c, cx| {
                            let sender = event.sender;
                            let msg = event.content;
                            if !c.devices.iter().any(|(user, _)| user == &sender)
                                || !accept(
                                    msg.ts,
                                    c.remote.get(&sender).map_or(0, |v| v.0),
                                    now_ms(),
                                )
                            {
                                return;
                            }
                            let expiry = msg.active.then(|| {
                                let timer = cx
                                    .background_executor()
                                    .timer(Duration::from_millis(remaining(msg.ts, now_ms())));
                                cx.spawn(async move |cx| {
                                    timer.await;
                                    cx.update(|cx| cx.refresh_windows());
                                })
                            });
                            c.remote.insert(sender, (msg.ts, expiry));
                            cx.refresh_windows();
                        })
                    });
                }
            });
            Session {
                core,
                room,
                key: None,
                toggle: false,
                background: false,
                share: false,
                mute: AgentMute::Off,
                inputs: Inputs::default(),
                active: false,
                mask: CallAudio::default(),
                devices: Devices::new(),
                sent: Devices::new(),
                last_ts: 0,
                remote: HashMap::new(),
                _listener: listener,
                release: None,
                timeout: None,
            }
        });
        if call.key != key || call.toggle != toggle || call.background != background {
            call.inputs = Inputs {
                external: call.inputs.external,
                ..Default::default()
            };
        }
        call.key = key;
        call.toggle = toggle;
        call.background = background;
        call.mute = mute;
        call.share = share;
        call.devices = devices;
        call.remote
            .retain(|sender, _| call.devices.iter().any(|(u, _)| u == sender));
        call.update(cx);
    });
}

pub(crate) fn shown(room: &str, p: &CallParticipant, cx: &App) -> bool {
    cx.try_global::<Voice>()
        .and_then(|v| v.call.as_ref())
        .is_some_and(|c| {
            c.room == room
                && if p.is_local {
                    c.active
                } else {
                    c.remote.get(&p.user_id).is_some_and(|(ts, expiry)| {
                        expiry.is_some() && remaining(*ts, now_ms()) > 0
                    })
                }
        })
}

pub(crate) fn recording(value: bool, cx: &mut App) {
    if cx.has_global::<Voice>() {
        cx.update_global::<Voice, _>(|ui, _| ui.recording = value);
    }
}

fn key(cx: &App) -> Option<&Hotkey> {
    cx.try_global::<Voice>()?.call.as_ref()?.key.as_ref()
}

fn press(source: Source, down: bool, cx: &mut App) {
    if down && cx.global::<Voice>().recording {
        return;
    }
    change(cx, |c, cx| {
        c.inputs.key(source, down, c.toggle);
        c.update(cx);
    });
}

pub(crate) fn key_down(e: &KeyDownEvent, typing: bool, cx: &mut App) {
    if !e.is_held
        && key(cx).is_some_and(|k| {
            k.counts_in_window(typing) && k.is_pressed_by(&e.keystroke.key, &e.keystroke.modifiers)
        })
    {
        press(Source::Window, true, cx);
    }
}
pub(crate) fn key_up(e: &KeyUpEvent, cx: &mut App) {
    if key(cx).is_some_and(|k| k.is_released_by(&e.keystroke.key)) {
        release_window(cx);
    }
}
pub(crate) fn modifiers_changed(e: &ModifiersChangedEvent, cx: &mut App) {
    if key(cx).is_some_and(|k| k.is_released_by_modifiers(&e.modifiers)) {
        release_window(cx);
    }
}
pub(crate) fn release_window(cx: &mut App) {
    if key(cx).is_some() {
        press(Source::Window, false, cx);
    }
}
pub(crate) fn system_key(e: &GlobalHotKeyEvent, cx: &mut App) {
    if system_hotkeys::owns(Owner::AgentVoice, e.id(), cx) {
        press(Source::System, e.state() == HotKeyState::Pressed, cx);
    }
}

pub fn agent_voice_launch(args: &[String], cx: &mut App) -> bool {
    let Some(i) = args.iter().position(|a| a == "--agent-voice") else {
        return false;
    };
    if cx.has_global::<Voice>() {
        change(cx, |c, cx| {
            c.inputs.command(args.get(i + 1).map(String::as_str));
            c.update(cx);
        });
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use diddy_core::settings::InputMode;

    #[test]
    fn disabled_preferences_never_reserve_a_key() {
        let mut s = Settings {
            agent_voice_detect: true,
            agent_voice_hotkey: "ctrl+k".into(),
            input_mode: InputMode::PushToTalk,
            push_to_talk_key: "ctrl+k".into(),
            ..Default::default()
        };
        assert!(crate::soundboard_hotkeys::rivals(&s).agent_voice.is_none());
        s.agent_voice_enabled = true;
        assert!(clashes(&s));
        s.agent_voice_detect = false;
        assert!(!clashes(&s));
    }

    #[test]
    fn a_toggle_heard_twice_is_still_one_press() {
        let mut input = Inputs::default();
        for expected in [true, false] {
            for source in [Source::Window, Source::System] {
                input.key(source, true, true);
            }
            for source in [Source::System, Source::Window] {
                input.key(source, false, true);
            }
            assert_eq!(input.wanted(), expected);
        }
    }

    #[test]
    fn hold_ends_only_after_the_last_source_releases() {
        let mut input = Inputs::default();
        input.key(Source::Window, true, false);
        input.key(Source::System, true, false);
        input.key(Source::Window, false, false);
        assert!(input.wanted());
        input.external = true;
        input.key(Source::System, false, false);
        assert!(input.wanted());
        input.external = false;
        assert!(!input.wanted());
    }

    #[test]
    fn external_commands_are_independent_of_the_hotkey() {
        let mut input = Inputs::default();
        for cmd in ["start", "start", "unknown"] {
            input.command(Some(cmd));
            assert!(input.wanted());
        }
        input.command(Some("toggle"));
        assert!(!input.wanted());
        input.key(Source::Window, true, false);
        input.command(Some("stop"));
        assert!(input.wanted());
    }

    #[test]
    fn audio_is_masked_only_during_dictation() {
        assert_eq!(mask(false, AgentMute::FullMute), CallAudio::default());
        assert_eq!(mask(true, AgentMute::Off), CallAudio::default());
        assert_eq!(
            mask(true, AgentMute::Mute),
            CallAudio {
                muted: true,
                deafened: false
            }
        );
        assert_eq!(
            mask(true, AgentMute::FullMute),
            CallAudio {
                muted: true,
                deafened: true
            }
        );
    }

    #[test]
    fn delayed_replayed_or_future_status_cannot_stick() {
        assert_eq!(remaining(420_000, 400_000), MAX_MS + 20_000);
        assert!(accept(400_000, 399_000, 401_000));
        assert!(!accept(400_000, 400_000, 401_000));
        assert!(!accept(399_000, 400_000, 401_000));
        assert!(!accept(100_000, 0, 400_000));
        assert!(!accept(500_000, 0, 400_000));
    }
}
