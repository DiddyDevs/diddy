//! Watch together (#89) as a `diddy:plugin` component. Only the conversion between the WIT
//! types and `diddy-watch-together`, which decides everything, and the calls of the host
//! functions; Diddy ships the built component (`assets/plugins/watch-together.wasm`).

// The generated exports take the flattened event.
#![allow(clippy::too_many_arguments)]

use std::collections::hash_map::RandomState;
use std::hash::BuildHasher as _;
use std::sync::{Mutex, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use diddy_watch_together::player::PlayerCommand;
use diddy_watch_together::{CallDevice, Event, Output, View, WATCH_EVENT, WatchPlugin, WatchPrefs};

wit_bindgen::generate!({
    path: "../diddy-plugins/wit",
    world: "plugin",
});

use diddy::plugin::host::{self, LogLevel};
use diddy::plugin::types as wit;

static STATE: Mutex<Option<WatchPlugin>> = Mutex::new(None);

struct Component;

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| {
            u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
        })
}

/// A random number below `n` (WASI's randomness seeds `RandomState`).
fn pick(n: usize) -> usize {
    let random = RandomState::new().hash_one(now_ms());
    usize::try_from(random % u64::try_from(n.max(1)).unwrap_or(1)).unwrap_or(0)
}

fn device(device: wit::CallDevice) -> CallDevice {
    CallDevice {
        user_id: device.user_id,
        device_id: device.device_id,
    }
}

fn event(event: wit::PluginEvent) -> Option<Event> {
    Some(match event {
        wit::PluginEvent::CallStarted(call) => Event::CallStarted {
            room: call.room_id,
            own_user: call.own_user_id,
            own_device: call.own_device_id,
            devices: call.devices.into_iter().map(device).collect(),
        },
        wit::PluginEvent::CallDevices(devices) => {
            Event::CallDevices(devices.into_iter().map(device).collect())
        }
        wit::PluginEvent::CallEnded => Event::CallEnded,
        wit::PluginEvent::CallMessage(message) => Event::CallMessage {
            event_type: message.event_type,
            sender: message.sender,
            content: message.content,
        },
        wit::PluginEvent::Tick => Event::Tick,
        wit::PluginEvent::HttpResponse((id, result)) => Event::HttpResponse {
            id,
            result: result.map(|response| (response.status, response.body)),
        },
        wit::PluginEvent::Player(wit::PlayerReport::Connected) => Event::PlayerConnected,
        wit::PluginEvent::Player(wit::PlayerReport::Message(data)) => Event::PlayerMessage(data),
        wit::PluginEvent::WatchPrefs(prefs) => Event::Prefs(WatchPrefs {
            volume: prefs.volume,
            muted: prefs.muted,
            quality: prefs.quality,
            sponsorblock: prefs.sponsorblock,
        }),
        wit::PluginEvent::WatchAction(action) => match action {
            wit::WatchAction::Start(input) => Event::Start(input),
            wit::WatchAction::StopForEveryone => Event::StopForEveryone,
            wit::WatchAction::CloseForMe => Event::CloseForMe,
            wit::WatchAction::Reopen => Event::Reopen,
        },
    })
}

fn player_command(command: PlayerCommand) -> wit::PlayerCommand {
    match command {
        PlayerCommand::Load { video_id, start } => {
            wit::PlayerCommand::Load(wit::VideoLoad { video_id, start })
        }
        PlayerCommand::Unload => wit::PlayerCommand::Unload,
        PlayerCommand::Listen => wit::PlayerCommand::Listen,
        PlayerCommand::Play => wit::PlayerCommand::Play,
        PlayerCommand::Pause => wit::PlayerCommand::Pause,
        PlayerCommand::SeekTo(seconds) => wit::PlayerCommand::SeekTo(seconds),
        PlayerCommand::SetRate(rate) => wit::PlayerCommand::SetRate(rate),
        PlayerCommand::SetVolume(volume) => wit::PlayerCommand::SetVolume(volume),
        PlayerCommand::Mute => wit::PlayerCommand::Mute,
        PlayerCommand::Unmute => wit::PlayerCommand::Unmute,
        PlayerCommand::SetQuality(quality) => wit::PlayerCommand::SetQuality(quality),
        PlayerCommand::ShowError(text) => wit::PlayerCommand::ShowError(text),
        PlayerCommand::ClearError => wit::PlayerCommand::ClearError,
    }
}

fn view(view: View) -> wit::WatchView {
    wit::WatchView {
        video: view.video.map(|video| wit::WatchVideo {
            session: video.session,
            video_id: video.video_id,
            changed_by: video.changed_by,
        }),
        closed: view.closed,
        toast: view.toast.map(|(id, text)| wit::WatchToast { id, text }),
        error: view.error,
        quality: view.quality,
    }
}

/// Asks the host for what the plugin decided. A refusal is logged, not fatal: a message that
/// does not go out is answered by the next change.
fn perform(plugin: &mut WatchPlugin, outputs: Vec<Output>) {
    for output in outputs {
        let result = match output {
            Output::Send { content, to } => host::send_call_message(
                WATCH_EVENT,
                &content,
                &to.into_iter()
                    .map(|device| wit::CallDevice {
                        user_id: device.user_id,
                        device_id: device.device_id,
                    })
                    .collect::<Vec<_>>(),
            ),
            Output::Player(command) => host::player(&player_command(command)),
            Output::Fetch { url, request } => {
                host::http_get(&url).map(|id| plugin.request_sent(id, request))
            }
            Output::SetTicks(interval) => host::set_ticks(interval),
            Output::View(shown) => host::set_watch_view(&view(shown)),
        };
        if let Err(error) = result {
            host::log(LogLevel::Warn, &error);
        }
    }
}

impl Guest for Component {
    fn init() -> Vec<CommandSpec> {
        Vec::new()
    }

    fn on_message(_message: MessageEvent) {}

    fn on_command(_invocation: CommandInvocation) -> CommandResult {
        CommandResult::Failed("Watch together has no commands.".into())
    }

    fn on_event(event_in: PluginEvent) -> Result<(), String> {
        let Some(event) = event(event_in) else {
            return Ok(());
        };
        let mut state = STATE.lock().unwrap_or_else(PoisonError::into_inner);
        let plugin = state.get_or_insert_with(WatchPlugin::default);
        let outputs = plugin.handle(event, now_ms(), pick)?;
        perform(plugin, outputs);
        Ok(())
    }
}

export!(Component);
