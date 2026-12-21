//! Watch together (#89) as a `diddy:plugin` component. Only the conversion between the WIT
//! types and `diddy-watch-together`, which decides everything, and the calls of the host
//! functions; Diddy ships the built component (`assets/plugins/watch-together.wasm`).

// The generated exports take the flattened event.
#![allow(clippy::too_many_arguments)]

use std::collections::hash_map::RandomState;
use std::hash::BuildHasher as _;
use std::sync::{Mutex, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use diddy_watch_together::page::{PAGE, page_messages};
use diddy_watch_together::view::{
    ButtonPress, CLOSE, CallView, LINK_EXPLANATION, MUTED, Press, QUALITY, START, STOP, VOLUME,
    press,
};
use diddy_watch_together::{
    CallDevice, Event, Output, SettingValue, WATCH_EVENT, WatchPlugin, WatchPrefs,
};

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
        wit::PluginEvent::Page(wit::PageReport::Connected(origin)) => Event::PageConnected(origin),
        wit::PluginEvent::Page(wit::PageReport::Message(data)) => Event::PlayerMessage(data),
        wit::PluginEvent::SettingsChanged => Event::Prefs(prefs()),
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
                    title: "Watch together".into(),
                    description: LINK_EXPLANATION.into(),
                    placeholder: "https://youtu.be/…".into(),
                    submit: "Start for everyone".into(),
                }),
            },
        }),
        panel: view.panel.map(|panel| {
            let mut controls = vec![
                wit::PanelControl::Volume(wit::VolumeControl {
                    setting: VOLUME.into(),
                    mute_setting: Some(MUTED.into()),
                    tooltip: "Your video volume".into(),
                    mute_tooltip: "Mute video".into(),
                    unmute_tooltip: "Unmute video".into(),
                }),
                wit::PanelControl::Choice(wit::ChoiceControl {
                    setting: QUALITY.into(),
                    caption: "Quality".into(),
                    tooltip: "Your video quality".into(),
                }),
            ];
            controls.extend(panel.now_playing.map(wit::PanelControl::Text));
            wit::CallPanel {
                icon: panel.icon.into(),
                title: panel.title.into(),
                page: Some(panel.page),
                browser_text: "The video plays in your browser".into(),
                browser_button: "Open player".into(),
                actions: vec![
                    wit::PanelAction::Link(youtube("YouTube", &panel.video_url)),
                    wit::PanelAction::Button(wit::PanelButton {
                        id: CLOSE.into(),
                        label: "Close for me".into(),
                        danger: false,
                    }),
                    wit::PanelAction::Button(wit::PanelButton {
                        id: STOP.into(),
                        label: "Stop for everyone".into(),
                        danger: true,
                    }),
                ],
                error: panel.error.map(|text| wit::PanelError {
                    text,
                    link: Some(youtube("Open on YouTube", &panel.video_url)),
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
            Output::SetPage => host::set_page(PAGE),
            Output::Player(command) => page_messages(&command, plugin.origin())
                .iter()
                .try_for_each(|message| host::page_post(message)),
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
        let Some(event) = event(event_in) else {
            return Ok(());
        };
        let mut state = STATE.lock().unwrap_or_else(PoisonError::into_inner);
        let plugin = state.get_or_insert_with(WatchPlugin::default);
        if matches!(event, Event::CallStarted { .. }) {
            // The choices as they are now, before the engine starts with them.
            let outputs = plugin.handle(Event::Prefs(prefs()), now_ms(), pick)?;
            perform(plugin, outputs);
        }
        let outputs = plugin.handle(event, now_ms(), pick)?;
        perform(plugin, outputs);
        Ok(())
    }
}

export!(Component);
