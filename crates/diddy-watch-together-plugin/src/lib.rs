//! Watch together (#89) as a `diddy:plugin` component. Only the conversion between the WIT
//! types and `diddy-watch-together`, which decides everything, and the calls of the host
//! functions; Diddy ships the built component (`assets/plugins/watch-together.wasm`).

// The generated exports take the flattened event.
#![allow(clippy::too_many_arguments)]

use std::collections::BTreeSet;
use std::collections::hash_map::RandomState;
use std::hash::BuildHasher as _;
use std::sync::{Mutex, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use diddy_watch_together::page::{PAGE, page_messages};
use diddy_watch_together::texts::texts;
use diddy_watch_together::view::{
    ButtonPress, CLOSE, CallView, MUTED, Press, QUALITY, START, STOP, VOLUME, press,
};
use diddy_watch_together::{
    CallDevice, Event, Inputs, Output, SettingValue, WATCH_EVENT, WatchPlugin, WatchPrefs,
};

wit_bindgen::generate!({
    path: "../diddy-plugins/wit",
    world: "plugin",
});

use diddy::plugin::host::{self, LogLevel};
use diddy::plugin::types as wit;

#[derive(Default)]
struct State {
    plugin: WatchPlugin,
    /// What the host last said about the call and the interface. Kept, because a tick comes
    /// twice a second; the host says when any of it changes.
    inputs: Inputs,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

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

/// The user's choices, from the plugin's settings.
fn prefs() -> WatchPrefs {
    let settings: Vec<(String, SettingValue)> = host::settings()
        .into_iter()
        .map(|(id, value)| {
            let value = match value {
                wit::SettingValue::Toggle(on) => SettingValue::Toggle(on),
                wit::SettingValue::Choice(choice) => SettingValue::Choice(choice),
                wit::SettingValue::Number(number) => SettingValue::Number(number),
            };
            (id, value)
        })
        .collect();
    WatchPrefs::from_settings(&settings)
}

/// Asks the host for the names of the people in the call. Whoever it no longer names, having
/// left, keeps the one they had.
fn remember_names(inputs: &mut Inputs, devices: &[CallDevice]) {
    let users: BTreeSet<&str> = devices.iter().map(|d| d.user_id.as_str()).collect();
    for user in users {
        if let Ok(Some(name)) = host::display_name(user) {
            inputs.names.insert(user.to_owned(), name);
        }
    }
}

/// The event for `diddy-watch-together`, with `inputs` brought up to date where the host's event
/// says something in them changed.
fn event(event: wit::PluginEvent, inputs: &mut Inputs) -> Option<Event> {
    Some(match event {
        wit::PluginEvent::CallStarted(call) => {
            let devices: Vec<_> = call.devices.into_iter().map(device).collect();
            *inputs = Inputs {
                language: host::language(),
                ..Inputs::default()
            };
            remember_names(inputs, &devices);
            Event::CallStarted {
                room: call.room_id,
                own_user: call.own_user_id,
                own_device: call.own_device_id,
                devices,
            }
        }
        wit::PluginEvent::CallDevices(devices) => {
            let devices: Vec<_> = devices.into_iter().map(device).collect();
            remember_names(inputs, &devices);
            Event::CallDevices(devices)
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
        wit::PluginEvent::Page(wit::PageReport::Connected(origin)) => Event::PageConnected(origin),
        wit::PluginEvent::Page(wit::PageReport::Message(data)) => Event::PlayerMessage(data),
        wit::PluginEvent::SettingsChanged => {
            inputs.language = host::language();
            Event::Prefs(prefs())
        }
        wit::PluginEvent::UiAction(action) => match press(&action.id, action.value)? {
            Press::Start(input) => Event::Start(input),
            Press::StopForEveryone => Event::StopForEveryone,
            Press::CloseForMe => Event::CloseForMe,
            Press::Reopen => Event::Reopen,
        },
    })
}

fn view(view: CallView) -> wit::CallView {
    let youtube = |label: &str, url: &str| wit::PanelLink {
        label: label.into(),
        url: url.into(),
    };
    wit::CallView {
        button: view.button.map(|button| wit::CallButton {
            icon: button.icon.into(),
            label: button.label.into(),
            lit: button.lit,
            press: match button.press {
                ButtonPress::Action(id) => wit::ButtonPress::Action(id.into()),
                ButtonPress::LinkDialog => wit::ButtonPress::Dialog(wit::CallDialog {
                    id: START.into(),
                    title: button.texts.watch_together.into(),
                    description: button.texts.link_explanation.into(),
                    placeholder: "https://youtu.be/…".into(),
                    submit: button.texts.start_for_everyone.into(),
                }),
            },
        }),
        panel: view.panel.map(|panel| {
            let texts = panel.texts;
            let mut controls = vec![
                wit::PanelControl::Volume(wit::VolumeControl {
                    setting: VOLUME.into(),
                    mute_setting: Some(MUTED.into()),
                    tooltip: texts.video_volume.into(),
                    mute_tooltip: texts.mute_video.into(),
                    unmute_tooltip: texts.unmute_video.into(),
                }),
                wit::PanelControl::Choice(wit::ChoiceControl {
                    setting: QUALITY.into(),
                    caption: texts.quality.into(),
                    tooltip: texts.video_quality.into(),
                }),
            ];
            controls.extend(panel.now_playing.map(wit::PanelControl::Text));
            wit::CallPanel {
                icon: panel.icon.into(),
                title: panel.title.into(),
                page: Some(panel.page),
                browser_text: texts.browser_text.into(),
                browser_button: texts.browser_button.into(),
                actions: vec![
                    wit::PanelAction::Link(youtube("YouTube", &panel.video_url)),
                    wit::PanelAction::Button(wit::PanelButton {
                        id: CLOSE.into(),
                        label: texts.close_for_me.into(),
                        danger: false,
                    }),
                    wit::PanelAction::Button(wit::PanelButton {
                        id: STOP.into(),
                        label: texts.stop_for_everyone.into(),
                        danger: true,
                    }),
                ],
                error: panel.error.map(|text| wit::PanelError {
                    text,
                    link: Some(youtube(texts.open_on_youtube, &panel.video_url)),
                }),
                controls,
                hint: panel.hint,
            }
        }),
        toast: view.toast.map(|(id, text)| wit::CallToast { id, text }),
    }
}

/// Asks the host for what the plugin decided. A refusal is logged, not fatal: a message that
/// does not go out is answered by the next change.
fn perform(state: &mut State, outputs: Vec<Output>) {
    let State { plugin, inputs } = state;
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
            Output::SetPage => host::set_page(PAGE),
            Output::Player(command) => {
                page_messages(&command, plugin.origin(), texts(&inputs.language))
                    .iter()
                    .try_for_each(|message| host::page_post(message))
            }
            Output::Fetch { url, request } => {
                host::http_get(&url).map(|id| plugin.request_sent(id, request))
            }
            Output::SetTicks(interval) => host::set_ticks(interval),
            Output::View(shown) => host::set_call_view(&view(shown)),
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
        let mut state = STATE.lock().unwrap_or_else(PoisonError::into_inner);
        let state = state.get_or_insert_with(State::default);
        let Some(event) = event(event_in, &mut state.inputs) else {
            return Ok(());
        };
        if matches!(event, Event::CallStarted { .. }) {
            // The choices as they are now, before the engine starts with them.
            let outputs =
                state
                    .plugin
                    .handle(Event::Prefs(prefs()), now_ms(), pick, &state.inputs)?;
            perform(state, outputs);
        }
        let outputs = state.plugin.handle(event, now_ms(), pick, &state.inputs)?;
        perform(state, outputs);
        Ok(())
    }
}

export!(Component);
