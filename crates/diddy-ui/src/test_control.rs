//! Remote control and audio metering for automated end-to-end call tests
//! (feature `test-control`; see `crates/diddy/TEST_CONTROL.md` for the protocol).
//!
//! With the feature compiled in and `DIDDY_TEST_CONTROL=<port>` set, a thread
//! listens on 127.0.0.1:<port>. Each line is a JSON request, each reply a JSON
//! line. Commands run on GPUI's main thread through the same functions the UI
//! uses (`Core` commands, `AppState`, the call view's join and mute actions),
//! so a test exercises what a user would.
//!
//! This is a development tool: it can sign in, send messages and join calls
//! without any confirmation. It only ever listens on the loopback interface
//! and is not part of any release build.

use std::cell::RefCell;
use std::io::{BufRead as _, BufReader, Write as _};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

use diddy_core::settings::CallDeviceKind;
use diddy_core::{
    CallAudio, CallParticipant, CallSessionView, CallStatus, EncryptionStatus, LoginRequest,
    Outgoing, SessionState, SetupRecovery, SyncState, SystemSoundState, meter,
};
use gpui::{
    App, AsyncApp, BackGestureEvent, BackGesturePhase, Keystroke, Modifiers, MouseMoveEvent,
    PinchEvent, PlatformInput, ScrollDelta, ScrollEvent, TouchEvent, TouchId, TouchPhase, point,
    px,
};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::automation::wait_until;
use crate::call_state::CallPrefs;
use crate::native::{Handed, Refused, Sharing};
use crate::settings as prefs;
use crate::state::AppState;
use crate::views;

/// The environment variable that turns the hook on.
const PORT_VARIABLE: &str = "DIDDY_TEST_CONTROL";
/// How long a connection waits for the app to answer one request.
const REPLY_TIMEOUT: Duration = Duration::from_secs(240);
const LOGIN_TIMEOUT: Duration = Duration::from_secs(60);
const CRYPTO_TIMEOUT: Duration = Duration::from_secs(20);
const JOIN_TIMEOUT: Duration = Duration::from_secs(90);

thread_local! {
    /// What is chosen in the photo library.
    static PHOTOS: RefCell<Vec<PathBuf>> = const { RefCell::new(Vec::new()) };
}

/// One request. `cmd` names it; unknown fields (such as a client's `id`) are
/// ignored and echoed back in the reply.
#[derive(Debug, Deserialize, PartialEq, Eq)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub(crate) enum Command {
    Ping,
    Status,
    Login {
        homeserver: String,
        user: String,
        password: String,
    },
    OpenRoom {
        room_id: String,
    },
    SendMessage {
        room_id: String,
        body: String,
    },
    JoinCall {
        room_id: String,
        #[serde(default = "yes")]
        audio: bool,
        #[serde(default)]
        video: bool,
    },
    LeaveCall,
    SetMute {
        muted: bool,
    },
    /// An absent field leaves that device alone; `""` selects the system default.
    SelectDevices {
        input: Option<String>,
        output: Option<String>,
    },
    ListDevices,
    CallState,
    /// Creates cross-signing and the recovery key like Settings → Security does.
    SetupRecovery {
        password: Option<String>,
        passphrase: Option<String>,
    },
    /// Unlocks secret storage with a recovery key, which verifies this session.
    Recover {
        key: String,
    },
    /// One step of a finger, which the headless displays of the tests do not have.
    Touch {
        phase: Phase,
        x: i32,
        y: i32,
    },
    /// Two fingers around a point that spread to `percent` of their distance since the last step.
    Pinch {
        phase: Phase,
        x: i32,
        y: i32,
        percent: u16,
    },
    /// A finger that throws what is at (`x`, `from`) towards `to`. All of it at once: with a
    /// request for each step the finger would rest between them.
    Flick {
        x: i32,
        from: i32,
        to: i32,
    },
    /// The swipe from the left edge of a phone: `percent` of the way across.
    /// It starts `y` below the top.
    BackGesture {
        phase: Phase,
        percent: u8,
        #[serde(default = "middle")]
        y: u16,
    },
    /// What a notch, a home indicator and a keyboard would cover.
    Insets {
        top: u16,
        bottom: u16,
        #[serde(default)]
        keyboard: u16,
        /// Of a phone on its side.
        #[serde(default)]
        left: u16,
        #[serde(default)]
        right: u16,
    },
    /// From now on files can be shared as on a phone. The system is slow and takes them all.
    Sharing,
    /// From now on there is a photo library as on a phone, in which one chooses these files.
    PhotoLibrary {
        paths: Vec<PathBuf>,
    },
    /// The computer wakes up, or a phone app comes back from the background.
    Wake,
    /// Whether the phone is in its power saving mode.
    LowPower {
        on: bool,
    },
    /// Opens the settings, on `page` (as `notifications`) or on their first one.
    OpenSettings {
        page: Option<String>,
    },
    /// Changes settings by their names in the settings file.
    ChangeSettings {
        values: serde_json::Map<String, Value>,
    },
    /// What a press on an icon in Settings → Appearance does. Answers with the marked icon at
    /// once; `status` has it once the system took it. The settings have to be open.
    ChooseIcon {
        id: String,
    },
    /// The wheel at a point of the window: `steps` turns of `dy` px each (up is positive).
    Scroll {
        x: i32,
        y: i32,
        dy: i32,
        #[serde(default = "once")]
        steps: u32,
        #[serde(default = "a_frame")]
        every_ms: u64,
    },
    /// Types into whatever has the keyboard, one character at a time.
    Type {
        text: String,
        #[serde(default = "a_frame")]
        every_ms: u64,
    },
    /// Presses a key or a shortcut (`ctrl-k`, `escape`).
    Key {
        keystroke: String,
    },
    /// Shows or hides the list of members beside the room.
    Members {
        show: bool,
    },
    /// What the main thread did since the last of these requests.
    #[cfg(feature = "profiling")]
    Frames,
    #[cfg(feature = "profiling")]
    CpuProfileStart,
    /// Writes the samples to a file, for `scripts/perf/flame.py`.
    #[cfg(feature = "profiling")]
    CpuProfileStop {
        path: PathBuf,
    },
    Quit,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Phase {
    Started,
    Moved,
    Ended,
    Cancelled,
}

impl From<Phase> for TouchPhase {
    fn from(phase: Phase) -> Self {
        match phase {
            Phase::Started => Self::Started,
            Phase::Moved => Self::Moved,
            Phase::Ended => Self::Ended,
            Phase::Cancelled => Self::Cancelled,
        }
    }
}

fn yes() -> bool {
    true
}

fn once() -> u32 {
    1
}

/// Milliseconds.
fn a_frame() -> u64 {
    16
}

fn middle() -> u16 {
    400
}

/// Parses one request line into the command and the client's `id`, if any.
pub(crate) fn parse_request(line: &str) -> Result<(Command, Option<Value>), String> {
    let value: Value = serde_json::from_str(line).map_err(|err| format!("invalid JSON: {err}"))?;
    let id = value.get("id").cloned();
    let command = Command::deserialize(&value).map_err(|err| format!("bad request: {err}"))?;
    Ok((command, id))
}

/// Turns the outcome into the reply line's object, with the request's `id`.
pub(crate) fn reply_object(result: Result<Value, String>, id: Option<Value>) -> Value {
    let mut object = match result {
        Ok(Value::Object(map)) => map,
        Ok(other) => {
            let mut map = serde_json::Map::new();
            map.insert("result".into(), other);
            map
        }
        Err(error) => {
            let mut map = serde_json::Map::new();
            map.insert("error".into(), Value::String(error));
            map.insert("ok".into(), Value::Bool(false));
            if let Some(id) = id {
                map.insert("id".into(), id);
            }
            return Value::Object(map);
        }
    };
    object.insert("ok".into(), Value::Bool(true));
    if let Some(id) = id {
        object.insert("id".into(), id);
    }
    Value::Object(object)
}

struct Request {
    command: Command,
    reply: mpsc::Sender<Result<Value, String>>,
}

/// Starts the server if `DIDDY_TEST_CONTROL` names a port.
pub(crate) fn init(cx: &mut App) {
    let Some(port) = std::env::var(PORT_VARIABLE).ok().filter(|v| !v.is_empty()) else {
        return;
    };
    let Ok(port) = port.parse::<u16>() else {
        tracing::error!(target: "diddy::test_control", "{PORT_VARIABLE}={port:?} is not a port");
        return;
    };
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let listener = match TcpListener::bind(address) {
        Ok(listener) => listener,
        Err(err) => {
            tracing::error!(target: "diddy::test_control", "cannot listen on {address}: {err}");
            return;
        }
    };
    tracing::warn!(target: "diddy::test_control", "TEST CONTROL listening on {address}");
    let (requests, incoming) = async_channel::unbounded::<Request>();
    let spawned = std::thread::Builder::new()
        .name("diddy-test-control".into())
        .spawn(move || {
            for stream in listener.incoming().flatten() {
                let requests = requests.clone();
                let _ = std::thread::Builder::new()
                    .name("diddy-test-control-conn".into())
                    .spawn(move || serve(stream, &requests));
            }
        });
    if let Err(err) = spawned {
        tracing::error!(target: "diddy::test_control", "cannot start the server thread: {err}");
        return;
    }
    cx.spawn(async move |cx| {
        while let Ok(Request { command, reply }) = incoming.recv().await {
            cx.spawn(async move |cx| {
                let result = run(command, cx).await;
                let _ = reply.send(result);
            })
            .detach();
        }
    })
    .detach();
}

fn serve(stream: TcpStream, requests: &async_channel::Sender<Request>) {
    let Ok(mut writer) = stream.try_clone() else {
        return;
    };
    for line in BufReader::new(stream).lines() {
        let Ok(line) = line else { return };
        if line.trim().is_empty() {
            continue;
        }
        let reply = match parse_request(&line) {
            Err(error) => reply_object(Err(error), None),
            Ok((command, id)) => {
                let (reply, answer) = mpsc::channel();
                if requests.send_blocking(Request { command, reply }).is_err() {
                    return;
                }
                let result = answer
                    .recv_timeout(REPLY_TIMEOUT)
                    .unwrap_or_else(|_| Err("the app did not answer in time".into()));
                reply_object(result, id)
            }
        };
        if writeln!(writer, "{reply}").is_err() {
            return;
        }
    }
}

async fn run(command: Command, cx: &mut AsyncApp) -> Result<Value, String> {
    match command {
        Command::Ping => Ok(json!({ "pong": true, "pid": std::process::id() })),
        Command::Status => Ok(cx.update(|cx| status(cx))),
        Command::Login {
            homeserver,
            user,
            password,
        } => {
            #[cfg(feature = "profiling")]
            crate::profiling::did("login", "", web_time::Instant::now());
            login(homeserver, user, password, cx).await
        }
        Command::OpenRoom { room_id } => {
            #[cfg(feature = "profiling")]
            crate::profiling::did("open_room", &room_id, web_time::Instant::now());
            cx.update(|cx| open_room(&room_id, cx))
        }
        Command::SendMessage { room_id, body } => send_message(room_id, body, cx).await,
        Command::JoinCall {
            room_id,
            audio,
            video,
        } => join_call(room_id, audio, video, cx).await,
        Command::LeaveCall => leave_call(cx).await,
        Command::SetMute { muted } => set_mute(muted, cx).await,
        Command::SelectDevices { input, output } => select_devices(input, output, cx).await,
        Command::ListDevices => list_devices(cx).await,
        Command::CallState => Ok(cx.update(|cx| call_state(cx))),
        Command::SetupRecovery {
            password,
            passphrase,
        } => setup_recovery(password, passphrase, cx).await,
        Command::Recover { key } => recover(key, cx).await,
        Command::Touch { phase, x, y } => {
            let position = point(px(x as f32), px(y as f32));
            let event = PlatformInput::Touch(TouchEvent {
                id: TouchId(1),
                phase: phase.into(),
                position,
                predicted_position: None,
                force: None,
            });
            dispatch(event, cx)
        }
        Command::Pinch {
            phase,
            x,
            y,
            percent,
        } => {
            let event = PlatformInput::Pinch(PinchEvent {
                position: point(px(x as f32), px(y as f32)),
                delta: f32::from(percent) / 100. - 1.,
                modifiers: Modifiers::default(),
                phase: phase.into(),
            });
            dispatch(event, cx)
        }
        Command::Flick { x, from, to } => cx.update(|cx| {
            const STEPS: i32 = 6;
            let window = *cx.windows().first().ok_or("no window")?;
            window
                .update(cx, |_, window, cx| {
                    for step in 0..=STEPS + 1 {
                        let phase = match step {
                            0 => TouchPhase::Started,
                            _ if step <= STEPS => TouchPhase::Moved,
                            _ => TouchPhase::Ended,
                        };
                        let y = from + (to - from) * step.min(STEPS) / STEPS;
                        let touch = TouchEvent {
                            id: TouchId(1),
                            phase,
                            position: point(px(x as f32), px(y as f32)),
                            predicted_position: None,
                            force: None,
                        };
                        window.dispatch_event(PlatformInput::Touch(touch), cx);
                        std::thread::sleep(Duration::from_millis(8));
                    }
                })
                .map_err(|err| format!("{err:#}"))?;
            Ok(json!({}))
        }),
        Command::BackGesture { phase, percent, y } => {
            let event = PlatformInput::BackGesture(BackGestureEvent {
                phase: match phase {
                    Phase::Started => BackGesturePhase::Started,
                    Phase::Moved => BackGesturePhase::Progressed,
                    Phase::Ended => BackGesturePhase::Committed,
                    Phase::Cancelled => BackGesturePhase::Cancelled,
                },
                start_position: point(px(4.), px(y.into())),
                progress: f32::from(percent) / 100.,
            });
            dispatch(event, cx)
        }
        Command::Insets {
            top,
            bottom,
            keyboard,
            left,
            right,
        } => cx.update(|cx| {
            let covered = gpui::Edges {
                top: top.into(),
                right: right.into(),
                bottom: bottom.into(),
                left: left.into(),
            };
            views::phone::pretend_insets(covered, keyboard.into());
            cx.refresh_windows();
            Ok(json!({}))
        }),
        Command::Sharing => cx.update(|cx| {
            cx.set_global(Sharing {
                share: |file, _| pretend_to_share(file),
                save_to_photos: |file, _| pretend_to_share(file),
            });
            cx.refresh_windows();
            Ok(json!({}))
        }),
        Command::PhotoLibrary { paths } => cx.update(|cx| {
            PHOTOS.replace(paths);
            cx.set_global(crate::PhotoLibrary(|_| {
                Box::pin(std::future::ready(Ok(Some(PHOTOS.with_borrow(Vec::clone)))))
            }));
            Ok(json!({}))
        }),
        Command::Wake => {
            cx.update(crate::wake::woke);
            Ok(json!({}))
        }
        Command::LowPower { on } => cx.update(|cx| {
            crate::settings::SHORT_OF_POWER.set(on);
            cx.refresh_windows();
            Ok(json!({}))
        }),
        Command::OpenSettings { page } => cx.update(|cx| {
            let window = crate::main_window(cx).ok_or("no window")?;
            window
                .update(cx, |root, window, cx| {
                    root.show_settings_page(page.as_deref(), window, cx)
                })
                .map_err(|err| format!("{err:#}"))?
                .then(|| json!({}))
                .ok_or_else(|| "no such page".to_owned())
        }),
        Command::ChangeSettings { values } => cx.update(|cx| {
            let mut all = serde_json::to_value(prefs::get(cx)).map_err(|err| err.to_string())?;
            for (name, value) in values {
                *all.get_mut(&name).ok_or(format!("no setting {name}"))? = value;
            }
            let changed = serde_json::from_value(all).map_err(|err| err.to_string())?;
            prefs::edit(cx, |settings| *settings = changed);
            Ok(json!({}))
        }),
        Command::ChooseIcon { id } => cx.update(|cx| {
            let window = crate::main_window(cx).ok_or("no window")?;
            let icon = crate::app_icon::find(&id);
            window
                .update(cx, |root, _, cx| root.choose_icon(icon, cx))
                .map_err(|err| format!("{err:#}"))?
                .map(|marked| json!({ "app_icon": marked }))
                .ok_or_else(|| "the settings are not open".to_owned())
        }),
        Command::Scroll {
            x,
            y,
            dy,
            steps,
            every_ms,
        } => {
            let position = point(px(x as f32), px(y as f32));
            let moved = PlatformInput::MouseMove(MouseMoveEvent {
                position,
                ..Default::default()
            });
            dispatch(moved, cx)?;
            let turn = ScrollEvent {
                position,
                delta: ScrollDelta::Pixels(point(px(0.), px(dy as f32))),
                ..Default::default()
            };
            for _ in 0..steps {
                dispatch(PlatformInput::Scroll(turn.clone()), cx)?;
                pause(every_ms, cx).await;
            }
            Ok(json!({}))
        }
        Command::Type { text, every_ms } => {
            for typed in text.chars() {
                press(character(typed), cx)?;
                pause(every_ms, cx).await;
            }
            Ok(json!({}))
        }
        Command::Key { keystroke } => {
            let os = cx.update(|cx| cx.platform_info().os);
            let key = Keystroke::parse_with_os(&keystroke, os).map_err(|err| format!("{err:#}"))?;
            press(key, cx)
        }
        Command::Members { show } => cx.update(|cx| {
            #[cfg(feature = "profiling")]
            crate::profiling::did("members", "", web_time::Instant::now());
            AppState::global(cx).update(cx, |state, cx| state.set_show_members(show, cx));
            Ok(json!({}))
        }),
        #[cfg(feature = "profiling")]
        Command::Frames => Ok(crate::profiling::take()),
        #[cfg(feature = "profiling")]
        Command::CpuProfileStart => crate::profiling::start_samples()
            .map(|()| json!({}))
            .map_err(|err| err.to_string()),
        #[cfg(feature = "profiling")]
        Command::CpuProfileStop { path } => {
            let write = async move { crate::profiling::stop_samples(&path) };
            let written = cx.background_executor().spawn(write).await;
            written.map_err(|err| err.to_string())
        }
        Command::Quit => {
            // The reply goes out first; quitting leaves the call.
            cx.update(|cx| cx.defer(|cx| cx.quit()));
            Ok(json!({ "quitting": true }))
        }
    }
}

async fn pause(ms: u64, cx: &AsyncApp) {
    cx.background_executor()
        .timer(Duration::from_millis(ms))
        .await;
}

/// The key that types a character.
fn character(typed: char) -> Keystroke {
    Keystroke {
        modifiers: Modifiers::default(),
        key: match typed {
            ' ' => "space".into(),
            _ => typed.to_lowercase().collect(),
        },
        key_char: Some(typed.into()),
    }
}

/// Presses a key, and says whether something took it.
fn press(key: Keystroke, cx: &mut AsyncApp) -> Result<Value, String> {
    cx.update(|cx| {
        let window = *cx.windows().first().ok_or("no window")?;
        #[cfg(feature = "profiling")]
        let (name, since) = (key.key.clone(), web_time::Instant::now());
        let claimed = window.update(cx, |_, window, cx| window.dispatch_keystroke(key, cx));
        #[cfg(feature = "profiling")]
        crate::profiling::did("key", &name, since);
        let claimed = claimed.map_err(|err| format!("{err:#}"))?;
        Ok(json!({ "claimed": claimed }))
    })
}

/// What the system would do with `file`, which has to be there for as long as it takes.
fn pretend_to_share(file: &Path) -> Handed {
    let file = file.to_owned();
    let (answer, asked) = async_channel::bounded(1);
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(1500));
        let there = std::fs::metadata(&file).is_ok_and(|meta| meta.len() > 0);
        tracing::info!(target: "diddy::test_control", "shared {}: {there}", file.display());
        let gone = || Refused::Failed("the file is gone".into());
        let _ = answer.send_blocking(there.then_some(()).ok_or_else(gone));
    });
    Box::pin(async move {
        let gone = |_| Err(Refused::Failed("no answer".into()));
        asked.recv().await.unwrap_or_else(gone)
    })
}

/// Hands `event` to the window as the platform would, and says whether something claimed it.
fn dispatch(event: PlatformInput, cx: &mut AsyncApp) -> Result<Value, String> {
    cx.update(|cx| {
        let window = *cx.windows().first().ok_or("no window")?;
        window
            .update(cx, |_, window, cx| {
                let result = window.dispatch_event(event, cx);
                json!({ "claimed": result.default_prevented })
            })
            .map_err(|err| format!("{err:#}"))
    })
}

fn core(cx: &App) -> diddy_core::Core {
    AppState::global(cx).read(cx).core().clone()
}

fn describe_session(session: &SessionState) -> Value {
    match session {
        SessionState::LoggedOut => json!({ "state": "logged_out" }),
        SessionState::Restoring => json!({ "state": "restoring" }),
        SessionState::LoggedIn { user_id, device_id } => {
            json!({ "state": "logged_in", "user_id": user_id, "device_id": device_id })
        }
    }
}

fn describe_sync(sync: &SyncState) -> Value {
    match sync {
        SyncState::Idle => json!("idle"),
        SyncState::Running => json!("running"),
        SyncState::Offline => json!("offline"),
        SyncState::Error(message) => json!({ "error": message }),
    }
}

fn snake(debug: &impl std::fmt::Debug) -> String {
    let text = format!("{debug:?}");
    let mut out = String::new();
    for (i, ch) in text.chars().enumerate() {
        if ch.is_uppercase() && i > 0 {
            out.push('_');
        }
        out.extend(ch.to_lowercase());
    }
    out
}

/// Where the crypto setup ended: the answer to "can this device exchange call
/// keys", i.e. whether our own device is cross-signed.
fn describe_encryption(status: &EncryptionStatus) -> Value {
    json!({
        "own_device_cross_signed": status.device == diddy_core::DeviceVerification::Verified,
        "device": snake(&status.device),
        "cross_signing": {
            "master": status.cross_signing.has_master,
            "self_signing": status.cross_signing.has_self_signing,
            "user_signing": status.cross_signing.has_user_signing,
            "complete": status.cross_signing.is_complete(),
        },
        "has_identity": status.has_identity,
        "recovery": snake(&status.recovery),
        "backup": snake(&status.backup),
        "other_sessions": status.other_sessions,
        "requestable_sessions": status.requestable_sessions,
    })
}

fn status(cx: &App) -> Value {
    let state = AppState::global(cx).read(cx);
    let rooms: Vec<Value> = state
        .rooms
        .iter()
        .map(|room| {
            let members = state.calls.participants_in(&room.id);
            json!({
                "id": room.id,
                "name": room.title(),
                "is_dm": room.is_direct,
                "is_encrypted": room.is_encrypted,
                "call": { "active": !members.is_empty(), "members": members },
            })
        })
        .collect();
    json!({
        "session": describe_session(&state.session),
        "sync": describe_sync(&state.sync),
        "encryption": describe_encryption(&state.encryption),
        "selected_room": state.selected_room,
        "in_call": state.calls.active_room(),
        "rooms": rooms,
        "app_icon": crate::app_icon::current(cx).id,
        "in_front": state.window_focused(),
        "notifications": crate::phone_alerts::access(cx).map(|access| snake(&access)),
    })
}

async fn login(
    homeserver: String,
    user: String,
    password: String,
    cx: &mut AsyncApp,
) -> Result<Value, String> {
    // The login page's own request, through the same `Core::login`.
    let request = LoginRequest {
        homeserver,
        username: user,
        password,
    };
    let login = cx.update(|cx| core(cx).login(request));
    login.await.map_err(|err| format!("{err:#}"))?;
    let signed_in = wait_until(cx, LOGIN_TIMEOUT, |cx| {
        matches!(
            AppState::global(cx).read(cx).session,
            SessionState::LoggedIn { .. }
        )
    })
    .await;
    if !signed_in {
        return Err("login succeeded but the app never reported a session".into());
    }
    // Nothing sets up cross-signing by itself after a password login; the user
    // does it in Settings → Security. Wait for the first key query to settle and
    // report where the crypto ended up (see `setup_recovery` and `recover`).
    let settled = wait_until(cx, CRYPTO_TIMEOUT, |cx| {
        AppState::global(cx).read(cx).encryption.device != diddy_core::DeviceVerification::Unknown
    })
    .await;
    let mut reply = cx.update(|cx| status(cx));
    if let Value::Object(map) = &mut reply {
        map.insert("crypto_settled".into(), json!(settled));
        map.remove("rooms");
    }
    Ok(reply)
}

fn open_room(room_id: &str, cx: &mut App) -> Result<Value, String> {
    let state = AppState::global(cx);
    if !state.read(cx).rooms.iter().any(|room| room.id == room_id) {
        return Err(format!("no joined room {room_id}"));
    }
    // Also moves the rail to where the room is listed, as opening it from a
    // notification does.
    state.update(cx, |state, cx| state.reveal_room(room_id.to_owned(), cx));
    Ok(json!({ "selected_room": state.read(cx).selected_room }))
}

async fn send_message(room_id: String, body: String, cx: &mut AsyncApp) -> Result<Value, String> {
    let send = cx.update(|cx| {
        let plain = !prefs::get(cx).markdown_formatting;
        core(cx).send_message(
            room_id,
            Outgoing {
                body,
                plain,
                ..Outgoing::default()
            },
        )
    });
    send.await.map_err(|err| format!("{err:#}"))?;
    Ok(json!({ "sent": true }))
}

async fn join_call(
    room_id: String,
    audio: bool,
    video: bool,
    cx: &mut AsyncApp,
) -> Result<Value, String> {
    cx.update(|cx| {
        let state = AppState::global(cx);
        if !state.read(cx).rooms.iter().any(|room| room.id == room_id) {
            return Err(format!("no joined room {room_id}"));
        }
        // What the call button of the room header does: open the room, join.
        state.update(cx, |state, cx| state.reveal_room(room_id.clone(), cx));
        let prefs = CallPrefs {
            microphone: audio,
            video,
            sound: true,
        };
        views::join_call(&state, room_id.clone(), prefs, cx);
        Ok(())
    })?;
    let finished = wait_until(cx, JOIN_TIMEOUT, |cx| {
        !AppState::global(cx).read(cx).calls.joining(&room_id)
    })
    .await;
    let error = cx.update(|cx| {
        AppState::global(cx)
            .read(cx)
            .calls
            .error_in(&room_id)
            .map(str::to_owned)
    });
    if let Some(error) = error {
        return Err(format!("the join failed: {error}"));
    }
    if !finished {
        return Err("the join did not finish in time".into());
    }
    Ok(cx.update(|cx| call_state(cx)))
}

async fn leave_call(cx: &mut AsyncApp) -> Result<Value, String> {
    let leave = cx.update(|cx| core(cx).leave_call());
    leave.await.map_err(|err| format!("{err:#}"))?;
    wait_until(cx, Duration::from_secs(10), |cx| {
        AppState::global(cx).read(cx).calls.session.is_none()
    })
    .await;
    Ok(cx.update(|cx| call_state(cx)))
}

async fn set_mute(muted: bool, cx: &mut AsyncApp) -> Result<Value, String> {
    cx.update(|cx| {
        let state = AppState::global(cx);
        let now = state
            .read(cx)
            .calls
            .live_audio()
            .ok_or("not in a call that is up")?;
        // The microphone button of the control bar.
        if now.muted != muted {
            views::press_microphone(&state, cx);
        }
        Ok::<(), &str>(())
    })?;
    wait_until(cx, Duration::from_secs(10), |cx| {
        AppState::global(cx)
            .read(cx)
            .calls
            .live_audio()
            .is_some_and(|audio: CallAudio| audio.muted == muted)
    })
    .await;
    Ok(cx.update(|cx| call_state(cx)))
}

async fn select_devices(
    input: Option<String>,
    output: Option<String>,
    cx: &mut AsyncApp,
) -> Result<Value, String> {
    for (kind, wanted) in [
        (CallDeviceKind::Microphone, input),
        (CallDeviceKind::Speakers, output),
    ] {
        let Some(wanted) = wanted else { continue };
        let id = Some(wanted).filter(|id| !id.is_empty());
        // What the device menu of the call bar does.
        let switching = cx.update(|cx| core(cx).set_call_device(kind, id.clone()));
        switching.await.map_err(|err| format!("{err:#}"))?;
        cx.update(|cx| {
            prefs::edit(cx, |settings| settings.call_devices.set_device(kind, id));
            crate::audio::device_changed(kind, cx);
        });
    }
    let devices = cx.update(|cx| prefs::get(cx).call_devices.clone());
    Ok(json!({
        "input": devices.device(CallDeviceKind::Microphone),
        "output": devices.device(CallDeviceKind::Speakers),
    }))
}

async fn list_devices(cx: &mut AsyncApp) -> Result<Value, String> {
    let devices = cx.update(|cx| core(cx).call_audio_devices());
    let devices = devices.await.map_err(|err| format!("{err:#}"))?;
    let list = |devices: &[diddy_core::MediaDevice]| -> Vec<Value> {
        devices
            .iter()
            .map(|d| json!({ "id": d.id, "name": d.name }))
            .collect()
    };
    let selected = cx.update(|cx| prefs::get(cx).call_devices.clone());
    Ok(json!({
        "inputs": list(&devices.inputs),
        "outputs": list(&devices.outputs),
        "selected_input": selected.device(CallDeviceKind::Microphone),
        "selected_output": selected.device(CallDeviceKind::Speakers),
        "test_audio_input": std::env::var("DIDDY_TEST_AUDIO_INPUT").ok(),
    }))
}

async fn setup_recovery(
    password: Option<String>,
    passphrase: Option<String>,
    cx: &mut AsyncApp,
) -> Result<Value, String> {
    let setup = cx.update(|cx| {
        core(cx).setup_recovery(SetupRecovery {
            passphrase,
            password,
        })
    });
    // Test accounts only: the key is returned so a second session can use it.
    let key = setup.await.map_err(|err| format!("{err:#}"))?;
    Ok(crypto_after(cx, json!({ "recovery_key": key })).await)
}

async fn recover(key: String, cx: &mut AsyncApp) -> Result<Value, String> {
    let recover = cx.update(|cx| core(cx).recover(key));
    recover.await.map_err(|err| format!("{err:#}"))?;
    Ok(crypto_after(cx, json!({ "recovered": true })).await)
}

/// The encryption state once it has had a moment to follow a change.
async fn crypto_after(cx: &mut AsyncApp, mut reply: Value) -> Value {
    wait_until(cx, Duration::from_secs(10), |cx| {
        AppState::global(cx).read(cx).encryption.device == diddy_core::DeviceVerification::Verified
    })
    .await;
    let encryption = cx.update(|cx| describe_encryption(&AppState::global(cx).read(cx).encryption));
    if let Value::Object(map) = &mut reply {
        map.insert("encryption".into(), encryption);
    }
    reply
}

fn describe_status(status: &CallStatus) -> Value {
    match status {
        CallStatus::Connecting => json!("connecting"),
        CallStatus::Ringing => json!("ringing"),
        CallStatus::Connected => json!("connected"),
        CallStatus::Reconnecting => json!("reconnecting"),
        CallStatus::Ended(reason) => json!({ "ended": snake(reason) }),
    }
}

fn reading(reading: &meter::Reading) -> Value {
    json!({
        "rms_dbfs": round1(reading.rms_dbfs),
        "peak_dbfs": round1(reading.peak_dbfs),
        "window_samples": reading.window_samples,
        "frames": reading.frames,
        "samples": reading.samples,
    })
}

fn round1(value: f64) -> f64 {
    (value * 10.0).round() / 10.0
}

fn participant(p: &CallParticipant, meters: &meter::Snapshot) -> Value {
    // A meter exists once the track was subscribed and delivers frames.
    let audio = meters.remote.iter().find(|(name, _)| *name == p.member_id);
    json!({
        "member_id": p.member_id,
        "user_id": p.user_id,
        "device_id": p.device_id,
        "is_local": p.is_local,
        "connected": p.connected,
        "audio_track_subscribed": audio.is_some(),
        "decryptable": p.key_problem.is_none(),
        "unable_to_decrypt": p.key_problem.is_some(),
        "speaking": p.speaking,
        "mic_muted": p.mic_muted,
        "camera_on": p.camera_on,
        "audio_meter": audio.map(|(_, r)| reading(r)),
    })
}

fn session_object(session: &CallSessionView, meters: &meter::Snapshot) -> Value {
    json!({
        "room_id": session.room_id,
        "status": describe_status(&session.status),
        "own_member_id": session.participants.iter().find(|p| p.is_local).map(|p| &p.member_id),
        "muted": session.muted,
        "deafened": session.deafened,
        "encrypted": session.encrypted,
        "participants": session.participants.iter().map(|p| participant(p, meters)).collect::<Vec<_>>(),
    })
}

/// Everything the call UI knows (there is no single "interruptions" struct in
/// the app; this collects what the call view shows as problems and notices).
fn call_state(cx: &App) -> Value {
    let state = AppState::global(cx).read(cx);
    let meters = meter::snapshot();
    let session = state.calls.session.as_ref();
    let room = session.map(|s| s.room_id.as_str());
    let interruptions = session.map(|s| {
        json!({
            "notice": s.notice.map(|notice| snake(&notice)),
            "mic_problem": s.mic_problem.map(|p| snake(&p)),
            "missing_keys": s.missing_keys,
            "ping_ms": s.ping_ms,
            "system_sound": match &s.system_sound {
                SystemSoundState::Failed { why, .. } => format!("failed: {why}"),
                other => snake(other),
            },
            "ended_reason": match &s.status {
                CallStatus::Ended(reason) => Some(snake(&reason)),
                _ => None,
            },
            "call_error": state.calls.error_in(&s.room_id),
        })
    });
    json!({
        "joined": session.is_some_and(|s| matches!(s.status, CallStatus::Connected | CallStatus::Reconnecting)),
        "joining": room.is_some_and(|room| state.calls.joining(room)),
        "session": session.map(|s| session_object(s, &meters)),
        "interruptions": interruptions,
        "meters": {
            "published_mic": reading(&meters.capture),
            "playback_mix": reading(&meters.output),
            "remote": meters.remote.iter().map(|(member, r)| json!({ "member_id": member, "meter": reading(r) })).collect::<Vec<_>>(),
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_every_command() {
        let parse = |line: &str| parse_request(line).map(|(command, _)| command);
        assert_eq!(parse(r#"{"cmd":"status"}"#), Ok(Command::Status));
        assert_eq!(
            parse(r#"{"cmd":"login","homeserver":"h","user":"u","password":"p"}"#),
            Ok(Command::Login {
                homeserver: "h".into(),
                user: "u".into(),
                password: "p".into()
            })
        );
        assert_eq!(
            parse(r#"{"cmd":"join_call","room_id":"!r:h"}"#),
            Ok(Command::JoinCall {
                room_id: "!r:h".into(),
                audio: true,
                video: false
            })
        );
        assert_eq!(
            parse(r#"{"cmd":"join_call","room_id":"!r:h","audio":false,"video":true}"#),
            Ok(Command::JoinCall {
                room_id: "!r:h".into(),
                audio: false,
                video: true
            })
        );
        assert_eq!(
            parse(r#"{"cmd":"select_devices","output":""}"#),
            Ok(Command::SelectDevices {
                input: None,
                output: Some(String::new())
            })
        );
        assert_eq!(
            parse(r#"{"cmd":"set_mute","muted":true}"#),
            Ok(Command::SetMute { muted: true })
        );
        assert_eq!(
            parse(r#"{"cmd":"touch","phase":"started","x":3,"y":4}"#),
            Ok(Command::Touch {
                phase: Phase::Started,
                x: 3,
                y: 4
            })
        );
        assert_eq!(
            parse(r#"{"cmd":"insets","top":59,"bottom":34}"#),
            Ok(Command::Insets {
                top: 59,
                bottom: 34,
                keyboard: 0,
                left: 0,
                right: 0
            })
        );
        assert_eq!(
            parse(r#"{"cmd":"open_settings"}"#),
            Ok(Command::OpenSettings { page: None })
        );
        assert_eq!(
            parse(r#"{"cmd":"choose_icon","id":"blue"}"#),
            Ok(Command::ChooseIcon { id: "blue".into() })
        );
        assert!(parse(r#"{"cmd":"change_settings","values":{"stay_connected":false}}"#).is_ok());
        assert_eq!(
            parse(r#"{"cmd":"scroll","x":1,"y":2,"dy":-3}"#),
            Ok(Command::Scroll {
                x: 1,
                y: 2,
                dy: -3,
                steps: 1,
                every_ms: 16
            })
        );
        assert_eq!(
            parse(r#"{"cmd":"type","text":"Hi","every_ms":50}"#),
            Ok(Command::Type {
                text: "Hi".into(),
                every_ms: 50
            })
        );
        assert_eq!(parse(r#"{"cmd":"quit"}"#), Ok(Command::Quit));
    }

    #[test]
    fn characters_are_keys_that_type_them() {
        let typed = |typed| (character(typed).key, character(typed).key_char);
        assert_eq!(typed('a'), ("a".into(), Some("a".into())));
        assert_eq!(typed('A'), ("a".into(), Some("A".into())));
        assert_eq!(typed(' '), ("space".into(), Some(" ".into())));
    }

    #[test]
    fn bad_requests_say_what_is_wrong() {
        assert!(parse_request("nope").unwrap_err().contains("invalid JSON"));
        assert!(
            parse_request(r#"{"cmd":"fly"}"#)
                .unwrap_err()
                .contains("bad request")
        );
        assert!(
            parse_request(r#"{"cmd":"open_room"}"#)
                .unwrap_err()
                .contains("room_id")
        );
        assert!(parse_request(r#"{"room_id":"x"}"#).is_err());
    }

    #[test]
    fn the_id_is_kept_and_echoed() {
        let (_, id) = parse_request(r#"{"cmd":"ping","id":7}"#).expect("parses");
        assert_eq!(id, Some(json!(7)));
        let ok = reply_object(Ok(json!({ "a": 1 })), id.clone());
        assert_eq!(ok, json!({ "a": 1, "ok": true, "id": 7 }));
        let failed = reply_object(Err("boom".into()), id);
        assert_eq!(failed, json!({ "ok": false, "error": "boom", "id": 7 }));
        assert_eq!(
            reply_object(Ok(json!(3)), None),
            json!({ "result": 3, "ok": true })
        );
    }

    #[test]
    fn debug_names_become_snake_case() {
        assert_eq!(snake(&CallStatus::Connecting), "connecting");
        assert_eq!(snake(&diddy_core::MicProblem::Denied), "denied");
        assert_eq!(snake(&diddy_core::SystemSoundState::Off), "off");
    }
}
