//! What the command line, agents and automations have the desktop app do (`diddy_cli`): the same as
//! the buttons, so that whoever sits at the computer sees it happen.

use std::time::Duration;

use diddy_core::{CallAudio, CallStatus, Core, CoreEvent, ShareSource};
use gpui::{App, AsyncApp, Global};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::audio::Audio;
use crate::call_state::CallPrefs;
use crate::state::AppState;
use crate::views;

/// How long joining a call may take.
const JOIN_TIMEOUT: Duration = Duration::from_secs(90);
/// How long a switch of the call may take until it shows.
const SWITCH_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a stream may take to start before somebody has to be asked to look at the screen.
const STREAM_TIMEOUT: Duration = Duration::from_secs(20);
const POLL: Duration = Duration::from_millis(100);

type Hear = dyn Fn(&Core, &CoreEvent);

/// Hears what every running account tells the app. Set by the program before [`crate::init`].
pub struct Observer(pub Box<Hear>);
impl Global for Observer {}

/// Whether a terminal finds the command `diddy`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Terminal {
    Ready,
    Missing,
    /// What to type instead, where that cannot be changed.
    Otherwise(String),
}

/// How to find that out, which is quick, and how to have terminals find it, which may take seconds
/// or say why it did not work. Set by the program; without it the settings do not speak of it.
#[derive(Clone, Copy)]
pub struct TerminalCommand {
    pub look: fn() -> Terminal,
    pub set_up: fn() -> Result<(), String>,
}
impl Global for TerminalCommand {}

/// Why something was not done.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    NotFound(String),
    Invalid(String),
    /// Somebody has to do something at the computer.
    NeedsUser(String),
    Failed(String),
}

impl Refusal {
    fn failed(err: &anyhow::Error) -> Self {
        Self::Failed(format!("{err:#}"))
    }
}

#[derive(Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case", tag = "command", content = "input")]
enum Command {
    Open {
        room: Option<String>,
        message: Option<String>,
        account: Option<String>,
    },
    Settings {
        page: Option<String>,
    },
    CallState {},
    Join {
        room: String,
        microphone: bool,
        camera: bool,
        account: Option<String>,
    },
    Leave {},
    Decline {
        room: String,
        account: Option<String>,
    },
    Microphone {
        on: bool,
    },
    Sound {
        on: bool,
    },
    Camera {
        on: bool,
    },
    Hand {
        raised: bool,
    },
    React {
        emoji: String,
    },
    Sources {},
    StartStream {
        room: Option<String>,
        source: Option<String>,
        microphone: bool,
        account: Option<String>,
    },
    StopStream {},
    Sounds {},
    Play {
        sound: String,
    },
}

/// The accounts that run, the one on screen first.
pub fn cores(cx: &App) -> Vec<Core> {
    AppState::global(cx).read(cx).cores().cloned().collect()
}

/// Does `command` with `input`, a JSON object, and says how things are after it. Rooms are given
/// by their ID.
pub async fn run(command: &str, input: Value, cx: &mut AsyncApp) -> Result<Value, Refusal> {
    let command = serde_json::from_value(json!({ "command": command, "input": input }))
        .map_err(|err| Refusal::Invalid(err.to_string()))?;
    match command {
        Command::Open {
            room,
            message,
            account,
        } => {
            if let Some(room) = room {
                show_account(account, cx).await?;
                cx.update(|cx| {
                    let state = AppState::global(cx);
                    state.update(cx, |state, cx| match message {
                        Some(message) => state.open_event(room, message, cx),
                        None => state.reveal_room(room, cx),
                    });
                    crate::uncover_rooms(cx);
                });
            }
            cx.update(crate::show_main_window);
            Ok(json!({}))
        }
        Command::Settings { page } => cx.update(|cx| {
            crate::show_main_window(cx);
            let window = crate::main_window(cx)
                .ok_or_else(|| Refusal::Failed("Diddy has no window.".into()))?;
            let shown = window.update(cx, |root, window, cx| {
                root.show_settings_page(page.as_deref(), window, cx)
            });
            match shown {
                Ok(true) => Ok(json!({})),
                Ok(false) => Err(Refusal::NotFound(format!(
                    "The settings have no page {}.",
                    page.unwrap_or_default()
                ))),
                Err(err) => Err(Refusal::failed(&err)),
            }
        }),
        Command::CallState {} => Ok(cx.update(|cx| call_state(cx))),
        Command::Join {
            room,
            microphone,
            camera,
            account,
        } => {
            show_account(account, cx).await?;
            join(room, microphone, camera, cx).await?;
            Ok(cx.update(|cx| call_state(cx)))
        }
        Command::Leave {} => {
            in_core(cx, |core| core.leave_call()).await?;
            settle(cx, |cx| {
                AppState::global(cx).read(cx).calls.session.is_none()
            })
            .await;
            Ok(cx.update(|cx| call_state(cx)))
        }
        Command::Decline { room, account } => {
            let core = cx.update(|cx| {
                let cores = cores(cx);
                let rings = cores.iter().find(|c| Some(c.account_id()) == account);
                rings.or(cores.first()).cloned()
            });
            let core = core.ok_or_else(|| Refusal::Failed("No account is open.".into()))?;
            let declined = core.decline_call(room).await;
            declined.map_err(|err| Refusal::failed(&err))?;
            Ok(json!({}))
        }
        Command::Microphone { on } => {
            switch(cx, views::press_microphone, move |audio| !audio.muted == on).await
        }
        Command::Sound { on } => {
            switch(cx, views::press_sound, move |audio| !audio.deafened == on).await
        }
        Command::Camera { on } => {
            in_call(cx)?;
            in_core(cx, |core| core.set_call_camera(on)).await?;
            Ok(cx.update(|cx| call_state(cx)))
        }
        Command::Hand { raised } => {
            in_call(cx)?;
            in_core(cx, |core| core.set_call_hand_raised(raised)).await?;
            Ok(cx.update(|cx| call_state(cx)))
        }
        Command::React { emoji } => {
            in_call(cx)?;
            in_core(cx, |core| core.send_call_reaction(emoji)).await?;
            Ok(json!({}))
        }
        Command::Sources {} => {
            let sources = in_core(cx, |core| core.call_share_sources()).await?;
            let sources: Vec<_> = sources
                .iter()
                .map(|source| {
                    json!({
                        "id": source_id(source),
                        "title": source.title,
                        "window": source.is_window,
                    })
                })
                .collect();
            Ok(json!({ "sources": sources, "system_asks": system_asks() }))
        }
        Command::StartStream {
            room,
            source,
            microphone,
            account,
        } => {
            if let Some(room) = room {
                show_account(account, cx).await?;
                let there = cx.update(|cx| {
                    let state = AppState::global(cx);
                    state.read(cx).calls.in_call(&room)
                });
                if !there {
                    join(room, microphone, false, cx).await?;
                }
            }
            in_call(cx)?;
            stream(source, cx).await?;
            Ok(cx.update(|cx| call_state(cx)))
        }
        Command::StopStream {} => {
            in_core(cx, |core| core.stop_call_screen_share()).await?;
            settle(cx, |cx| !is_streaming(cx)).await;
            Ok(cx.update(|cx| call_state(cx)))
        }
        Command::Sounds {} => {
            let clips = clips(cx).await?;
            let clips: Vec<_> = clips
                .iter()
                .map(|clip| {
                    json!({
                        "id": clip.id.to_string(),
                        "name": clip.name,
                        "emoji": clip.emoji,
                        "duration_ms": clip.duration_ms,
                    })
                })
                .collect();
            Ok(json!({ "sounds": clips }))
        }
        Command::Play { sound } => {
            in_call(cx)?;
            let clips = clips(cx).await?;
            let names = clips
                .iter()
                .map(|clip| (clip.id.to_string(), clip.name.as_str()));
            let index = pick(names, &sound)
                .ok_or_else(|| Refusal::NotFound(format!("The soundboard has no {sound}.")))?;
            let id = clips[index].id;
            // The same press stops a sound that plays, which nobody asked for here.
            let playing = cx.update(|cx| {
                cx.global::<crate::soundboard_player::NowPlaying>().clip() == Some(id)
            });
            if !playing {
                let play = cx.update(|cx| crate::soundboard_player::toggle(id, cx));
                play.await.map_err(|err| Refusal::failed(&err))?;
            }
            Ok(json!({}))
        }
    }
}

async fn clips(cx: &mut AsyncApp) -> Result<Vec<diddy_audio::Clip>, Refusal> {
    let library = cx.update(|cx| {
        cx.try_global::<Audio>()
            .map(|audio| audio.soundboard.clone())
    });
    let library = library.ok_or_else(|| Refusal::Failed("There is no soundboard.".into()))?;
    let reading = cx
        .background_executor()
        .spawn(async move { library.list() });
    reading.await.map_err(|err| Refusal::failed(&err))
}

/// The one entry that `wanted` names: by ID, by name, or by a part of only one name.
fn pick<'a>(entries: impl Iterator<Item = (String, &'a str)>, wanted: &str) -> Option<usize> {
    let wanted = wanted.trim().to_lowercase();
    let entries: Vec<_> = entries
        .map(|(id, name)| (id, name.to_lowercase()))
        .collect();
    let exact = entries.iter().position(|(id, _)| *id == wanted);
    let exact = exact.or_else(|| entries.iter().position(|(_, name)| *name == wanted));
    if exact.is_some() || wanted.is_empty() {
        return exact;
    }
    let mut close = entries
        .iter()
        .enumerate()
        .filter(|(_, (_, name))| name.contains(&wanted));
    let (index, _) = close.next()?;
    close.next().is_none().then_some(index)
}

/// Screens and windows have numbers of their own that may be the same.
fn source_id(source: &ShareSource) -> String {
    let kind = if source.is_window { "window" } else { "screen" };
    format!("{kind}:{}", source.id)
}

/// Whether the system has the user choose what to stream, whatever we ask for.
fn system_asks() -> bool {
    cfg!(target_os = "linux") && std::env::var_os("WAYLAND_DISPLAY").is_some()
}

/// Has the core of the account on screen do something.
async fn in_core<T>(
    cx: &mut AsyncApp,
    run: impl FnOnce(&Core) -> diddy_core::CoreFuture<T>,
) -> Result<T, Refusal> {
    let running = cx.update(|cx| run(AppState::global(cx).read(cx).core()));
    running.await.map_err(|err| Refusal::failed(&err))
}

fn in_call(cx: &mut AsyncApp) -> Result<(), Refusal> {
    let up = cx.update(|cx| AppState::global(cx).read(cx).calls.live_audio().is_some());
    up.then_some(())
        .ok_or_else(|| Refusal::Invalid("Diddy is in no call. Join one first.".into()))
}

/// Brings the account with this ID on screen: rooms are shown and calls are made there.
async fn show_account(account: Option<String>, cx: &mut AsyncApp) -> Result<(), Refusal> {
    let switching = cx.update(|cx| {
        let state = AppState::global(cx);
        let id = account.filter(|id| *id != state.read(cx).core().account_id())?;
        Some(state.update(cx, |state, cx| state.open_account(id, cx)))
    });
    match switching {
        Some(switching) => switching.await.map_err(|err| Refusal::failed(&err)),
        None => Ok(()),
    }
}

/// Waits until `done` holds, for as long as switches take. Returns whether it did.
async fn settle(cx: &mut AsyncApp, done: impl FnMut(&mut App) -> bool) -> bool {
    wait_until(cx, SWITCH_TIMEOUT, done).await
}

/// Polls `done` until it holds or `timeout` is over; returns whether it held.
pub(crate) async fn wait_until(
    cx: &mut AsyncApp,
    timeout: Duration,
    mut done: impl FnMut(&mut App) -> bool,
) -> bool {
    let mut waited = Duration::ZERO;
    loop {
        if cx.update(&mut done) {
            return true;
        }
        if waited >= timeout {
            return false;
        }
        cx.background_executor().timer(POLL).await;
        waited += POLL;
    }
}

/// What the call button of the room header does: opens the room and joins.
async fn join(
    room: String,
    microphone: bool,
    camera: bool,
    cx: &mut AsyncApp,
) -> Result<(), Refusal> {
    cx.update(|cx| {
        crate::show_main_window(cx);
        let state = AppState::global(cx);
        if state.read(cx).calls.in_call(&room) {
            return;
        }
        state.update(cx, |state, cx| state.reveal_room(room.clone(), cx));
        let prefs = CallPrefs {
            microphone,
            video: camera,
            sound: true,
        };
        views::join_call(&state, room.clone(), prefs, cx);
    });
    let finished = wait_until(cx, JOIN_TIMEOUT, |cx| {
        !AppState::global(cx).read(cx).calls.joining(&room)
    });
    if !finished.await {
        return Err(Refusal::Failed("Joining the call takes too long.".into()));
    }
    let error = cx.update(|cx| {
        let state = AppState::global(cx);
        state.read(cx).calls.error_in(&room).map(str::to_owned)
    });
    if let Some(error) = error {
        return Err(Refusal::Failed(error));
    }
    // The join is done a moment before the call says so.
    let up = settle(cx, |cx| {
        AppState::global(cx).read(cx).calls.live_audio().is_some()
    });
    if up.await {
        Ok(())
    } else {
        Err(Refusal::Failed("The call did not come up.".into()))
    }
}

/// Presses a button of the call unless things are as wanted already, and waits until they are.
async fn switch(
    cx: &mut AsyncApp,
    press: fn(&gpui::Entity<AppState>, &mut App),
    is_as_wanted: impl Fn(CallAudio) -> bool + Copy,
) -> Result<Value, Refusal> {
    in_call(cx)?;
    let holds = move |cx: &mut App| {
        let audio = AppState::global(cx).read(cx).calls.live_audio();
        audio.is_some_and(is_as_wanted)
    };
    let pressed = cx.update(|cx| {
        let press_it = !holds(cx);
        if press_it {
            press(&AppState::global(cx), cx);
        }
        press_it
    });
    if pressed && !settle(cx, holds).await {
        return Err(Refusal::Failed("The call did not take the switch.".into()));
    }
    Ok(cx.update(|cx| call_state(cx)))
}

fn is_streaming(cx: &App) -> bool {
    let state = AppState::global(cx).read(cx);
    state
        .calls
        .session
        .as_ref()
        .is_some_and(|call| call.screen_sharing)
}

async fn stream(source: Option<String>, cx: &mut AsyncApp) -> Result<(), Refusal> {
    if cx.update(|cx| is_streaming(cx)) {
        return Err(Refusal::Invalid(
            "Diddy streams already. Stop that stream first.".into(),
        ));
    }
    // Where the system asks, what is asked for here means nothing.
    let source = match source.filter(|_| !system_asks()) {
        Some(wanted) => {
            let sources = in_core(cx, |core| core.call_share_sources()).await?;
            let names = sources.iter().map(|s| (source_id(s), s.title.as_str()));
            let index = pick(names, &wanted).ok_or_else(|| {
                Refusal::NotFound(format!("{wanted} is not one screen or window."))
            })?;
            Some(sources[index].clone())
        }
        None => None,
    };
    let starting = cx.update(|cx| {
        let core = AppState::global(cx).read(cx).core().clone();
        core.start_call_screen_share(source)
    });
    // It goes on while somebody looks for the right window in the dialog of the system.
    let (done, ended) = async_channel::bounded(1);
    cx.spawn(async move |_| {
        let _ = done.send(starting.await).await;
    })
    .detach();
    let mut outcome = None;
    let decided = wait_until(cx, STREAM_TIMEOUT, |cx| {
        if let Ok(ended) = ended.try_recv() {
            outcome = Some(ended);
        }
        is_streaming(cx) || matches!(outcome, Some(Err(_)))
    });
    let decided = decided.await;
    match outcome {
        Some(Err(err)) if cfg!(target_os = "macos") => Err(Refusal::NeedsUser(format!(
            "{err:#} If macOS has not been asked yet, somebody has to allow Diddy to record the \
             screen in System Settings → Privacy & Security."
        ))),
        Some(Err(err)) => Err(Refusal::failed(&err)),
        _ if decided => Ok(()),
        _ => Err(Refusal::NeedsUser(
            "Somebody has to choose the screen in the dialog on the computer. The stream starts \
             then; `call.state` tells."
                .into(),
        )),
    }
}

/// The call this computer is in.
fn call_state(cx: &App) -> Value {
    let state = AppState::global(cx).read(cx);
    let Some(call) = state.calls.session.as_ref() else {
        return json!({ "in_call": false });
    };
    let status = match call.status {
        CallStatus::Connecting => "connecting",
        CallStatus::Ringing => "ringing",
        CallStatus::Connected => "connected",
        CallStatus::Reconnecting => "reconnecting",
        CallStatus::Ended(_) => "ended",
    };
    let people: Vec<_> = call
        .participants
        .iter()
        .map(|person| {
            json!({
                "user_id": person.user_id,
                "me": person.is_local,
                "speaking": person.speaking,
                "microphone": !person.mic_muted,
                "camera": person.camera_on,
                "streaming": person.screen_sharing,
                "hand_raised": person.hand_raised,
            })
        })
        .collect();
    let room = state.rooms.iter().find(|room| room.id == call.room_id);
    json!({
        "in_call": status != "ended",
        "status": status,
        "room_id": call.room_id,
        "room_name": room.map(|room| room.title()),
        "microphone": !call.muted,
        "sound": !call.deafened,
        "camera": call.camera_on,
        "streaming": call.screen_sharing,
        "people": people,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(command: &str, input: Value) -> Result<Command, String> {
        serde_json::from_value(json!({ "command": command, "input": input }))
            .map_err(|err| err.to_string())
    }

    #[test]
    fn commands_come_as_name_and_input() {
        assert_eq!(parse("leave", json!({})), Ok(Command::Leave {}));
        assert_eq!(
            parse(
                "start_stream",
                json!({ "microphone": false, "room": "!a:x", "account": "o" })
            ),
            Ok(Command::StartStream {
                room: Some("!a:x".into()),
                source: None,
                microphone: false,
                account: Some("o".into()),
            })
        );
        assert!(parse("explode", json!({})).is_err());
    }

    #[test]
    fn one_source_or_none() {
        let sources = [
            ("screen:1", "Screen 1"),
            ("window:1", "Editor – main.rs"),
            ("window:2", "Editor – lib.rs"),
        ];
        let pick = |wanted: &str| {
            let sources = sources.iter().map(|(id, name)| ((*id).to_owned(), *name));
            super::pick(sources, wanted)
        };
        assert_eq!(pick("window:1"), Some(1));
        assert_eq!(pick("screen 1"), Some(0));
        assert_eq!(pick("lib.rs"), Some(2));
        // Which editor? Nothing is streamed on a guess.
        assert_eq!(pick("editor"), None);
        assert_eq!(pick(""), None);
        assert_eq!(pick("terminal"), None);
    }
}
