//! Games in calls (#830) as a `diddy:plugin` component. Only the conversion between the WIT
//! types and `diddy-games`, which decides everything, and the calls of the host functions;
//! Diddy ships the built component (`assets/plugins/games.wasm`).
//!
//! Nothing here may put a message or what the page gets into a log or an error: they hold
//! hands.

// The generated exports take the flattened event.
#![allow(clippy::too_many_arguments)]

use std::collections::BTreeMap;
use std::sync::{Mutex, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use diddy_games::engine::Send as Outgoing;
use diddy_games::page;
use diddy_games::plugin::{CallView, Event, GamesPlugin, Inputs, Output};
use diddy_games::protocol::{CallDevice, GAMES_EVENT};

wit_bindgen::generate!({
    path: "../diddy-plugins/wit",
    world: "plugin",
});

use diddy::plugin::host::{self, LogLevel};
use diddy::plugin::types as wit;

/// An icon every host that runs plugins with a call view knows.
const OLDER_ICON: &str = "ball";

#[derive(Default)]
struct State {
    plugin: GamesPlugin,
    /// What the host last said about the call and the interface. Kept, because a tick comes
    /// every 200 ms; the host says when any of it changes.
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

/// A uniform number below `n` (0 for `n` of 0 or 1) from `random`'s uniform numbers: those
/// of the last, incomplete run of `n` are drawn again, so that no result is likelier.
fn uniform_below(n: usize, mut random: impl FnMut() -> u64) -> usize {
    let n = u64::try_from(n).unwrap_or(u64::MAX).max(1);
    // 2^64 mod n numbers are too many for whole runs.
    let too_many = (u64::MAX % n + 1) % n;
    loop {
        let drawn = random();
        if drawn <= u64::MAX - too_many {
            return usize::try_from(drawn % n).unwrap_or(0);
        }
    }
}

/// What shuffles and deals: the system's secure random numbers. Without them there is no
/// game, so a failure stops the plugin rather than dealing predictably.
fn pick(n: usize) -> usize {
    uniform_below(n, || {
        getrandom::u64().expect("the system has random numbers")
    })
}

/// Adds the names of `users` that the host knows. Whoever it no longer names, having left the
/// call, keeps the one they had: a closed table still shows them.
fn remember_names<'a>(
    names: &mut BTreeMap<String, String>,
    users: impl IntoIterator<Item = &'a str>,
    mut name_of: impl FnMut(&str) -> Option<String>,
) {
    for user in users {
        if let Some(name) = name_of(user) {
            names.insert(user.to_owned(), name);
        }
    }
}

/// Shows something with `icon`, or with [`OLDER_ICON`] on a host that does not know it.
fn with_icon<E>(icon: &str, mut show: impl FnMut(&str) -> Result<(), E>) -> Result<(), E> {
    show(icon).or_else(|_| show(OLDER_ICON))
}

fn device(device: wit::CallDevice) -> CallDevice {
    CallDevice {
        user_id: device.user_id,
        device_id: device.device_id,
    }
}

fn wit_device(device: &CallDevice) -> wit::CallDevice {
    wit::CallDevice {
        user_id: device.user_id.clone(),
        device_id: device.device_id.clone(),
    }
}

/// Asks the host again who is in the call by name and who can be reached encrypted.
fn refresh_people(inputs: &mut Inputs, devices: &[CallDevice]) {
    let users: std::collections::BTreeSet<&str> =
        devices.iter().map(|d| d.user_id.as_str()).collect();
    remember_names(&mut inputs.names, users, |user| {
        host::display_name(user).ok().flatten()
    });
    inputs.encrypted = encrypted_devices();
}

fn encrypted_devices() -> Vec<CallDevice> {
    // An error only without a call, when nothing is sent either.
    host::encrypted_devices()
        .unwrap_or_default()
        .into_iter()
        .map(device)
        .collect()
}

/// The event for `diddy-games`, with `inputs` brought up to date where the host's event says
/// something in them changed.
fn event(event: wit::PluginEvent, inputs: &mut Inputs) -> Option<Event> {
    Some(match event {
        wit::PluginEvent::CallStarted(call) => {
            let devices: Vec<_> = call.devices.into_iter().map(device).collect();
            *inputs = Inputs {
                language: host::language(),
                ..Inputs::default()
            };
            refresh_people(inputs, &devices);
            Event::CallStarted {
                room: call.room_id,
                own: CallDevice {
                    user_id: call.own_user_id,
                    device_id: call.own_device_id,
                },
                devices,
            }
        }
        wit::PluginEvent::CallDevices(devices) => {
            let devices: Vec<_> = devices.into_iter().map(device).collect();
            refresh_people(inputs, &devices);
            Event::CallDevices(devices)
        }
        wit::PluginEvent::CallEnded => Event::CallEnded,
        wit::PluginEvent::CallMessage(message) => Event::CallMessage {
            event_type: message.event_type,
            sender: message.sender,
            content: message.content,
        },
        wit::PluginEvent::Tick => Event::Tick,
        wit::PluginEvent::SettingsChanged => {
            inputs.language = host::language();
            // The page and the call view follow as with any tick.
            Event::Tick
        }
        wit::PluginEvent::Page(wit::PageReport::Connected(_)) => Event::PageConnected,
        wit::PluginEvent::Page(wit::PageReport::Message(text)) => Event::PageMessage(text),
        wit::PluginEvent::UiAction(action) => Event::UiAction(action.id),
        wit::PluginEvent::HttpResponse(_) => return None,
    })
}

fn view(view: &CallView, icon: &str) -> wit::CallView {
    wit::CallView {
        button: view.button.as_ref().map(|button| wit::CallButton {
            icon: icon.into(),
            label: button.label.into(),
            lit: button.lit,
            press: wit::ButtonPress::Action(button.action.into()),
        }),
        panel: view.panel.as_ref().map(|panel| wit::CallPanel {
            icon: icon.into(),
            title: panel.title.into(),
            page: Some(panel.page.clone()),
            browser_text: panel.browser_text.into(),
            browser_button: panel.browser_button.into(),
            actions: vec![wit::PanelAction::Button(wit::PanelButton {
                id: panel.action.into(),
                label: panel.label.into(),
                danger: false,
            })],
            error: None,
            controls: Vec::new(),
            hint: String::new(),
        }),
        toast: view.toast.as_ref().map(|(id, text)| wit::CallToast {
            id: *id,
            text: text.clone(),
        }),
    }
}

/// Hands `send` to the host: a hidden one only ever through the encrypted way.
fn send(send: &Outgoing) -> Result<(), String> {
    match send {
        Outgoing::Ordinary { content, to } => host::send_call_message(
            GAMES_EVENT,
            content,
            &to.iter().map(wit_device).collect::<Vec<_>>(),
        ),
        Outgoing::Encrypted { content, to } => {
            host::send_encrypted_call_message(GAMES_EVENT, content, &[wit_device(to)])
        }
    }
}

/// Asks the host for what the plugin decided. A refusal is logged, not fatal: the engine hears
/// of a message that did not go out and owes it again.
fn perform(state: &mut State, outputs: Vec<Output>, now: u64) {
    let mut unsent = Vec::new();
    for output in outputs {
        let result = match output {
            Output::Send(message) => send(&message).inspect_err(|_| unsent.push(message)),
            Output::SetTicks(interval) => host::set_ticks(interval),
            Output::SetPage => host::set_page(&page::document()),
            Output::PagePost(text) => host::page_post(&text),
            Output::View(shown) => {
                let icon = shown.button.as_ref().map_or(OLDER_ICON, |b| b.icon);
                with_icon(icon, |icon| host::set_call_view(&view(&shown, icon)))
            }
        };
        if let Err(error) = result {
            host::log(LogLevel::Warn, &error);
        }
    }
    for message in &unsent {
        state.plugin.unsent(message, now);
    }
    // The keys may be gone since the host last said so.
    if unsent
        .iter()
        .any(|m| matches!(m, Outgoing::Encrypted { .. }))
    {
        state.inputs.encrypted = encrypted_devices();
    }
}

impl Guest for Component {
    fn init() -> Vec<CommandSpec> {
        Vec::new()
    }

    fn on_message(_message: MessageEvent) {}

    fn on_command(_invocation: CommandInvocation) -> CommandResult {
        CommandResult::Failed("Games has no commands.".into())
    }

    fn on_event(event_in: PluginEvent) -> Result<(), String> {
        let mut state = STATE.lock().unwrap_or_else(PoisonError::into_inner);
        let state = state.get_or_insert_with(State::default);
        let Some(event) = event(event_in, &mut state.inputs) else {
            return Ok(());
        };
        let now = now_ms();
        let outputs = state.plugin.handle(event, now, pick, &state.inputs);
        perform(state, outputs, now);
        Ok(())
    }
}

export!(Component);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_are_below_n_and_the_incomplete_run_is_drawn_again() {
        // 2^64 = 6 * q + 4: the four highest numbers would favour 0 to 3.
        let mut drawn = [u64::MAX, u64::MAX - 3, u64::MAX - 4].into_iter();
        let picked = uniform_below(6, || drawn.next().expect("a number"));
        assert_eq!(picked as u64, (u64::MAX - 4) % 6);
        assert!(drawn.next().is_none());
        // A power of two divides 2^64: nothing is drawn again.
        assert_eq!(uniform_below(8, || u64::MAX), 7);
        for n in [0, 1] {
            assert_eq!(uniform_below(n, || u64::MAX), 0);
        }
        // Every result comes up as often as every other over whole runs.
        let mut counts = [0; 52];
        for drawn in 0..52 * 3 {
            counts[uniform_below(52, || drawn)] += 1;
        }
        assert_eq!(counts, [3; 52]);
    }

    #[test]
    fn the_systems_numbers_stay_below_n() {
        for n in 1..200 {
            assert!(pick(n) < n);
        }
    }

    #[test]
    fn names_stay_after_somebody_left() {
        let mut names = BTreeMap::new();
        remember_names(&mut names, ["@a:x", "@b:x"], |user| {
            (user == "@a:x").then(|| "Alice".into())
        });
        assert_eq!(names, BTreeMap::from([("@a:x".into(), "Alice".into())]));
        remember_names(&mut names, ["@a:x"], |_| None);
        assert_eq!(names["@a:x"], "Alice");
        remember_names(&mut names, ["@a:x"], |_| Some("Ally".into()));
        assert_eq!(names["@a:x"], "Ally");
    }

    #[test]
    fn an_older_host_gets_an_icon_it_knows() {
        let mut tried = Vec::new();
        let shown = with_icon("dice", |icon| {
            tried.push(icon.to_owned());
            if icon == "dice" { Err(()) } else { Ok(()) }
        });
        assert_eq!((shown, tried), (Ok(()), vec!["dice".into(), "ball".into()]));
        let mut tried = 0;
        assert_eq!(
            with_icon("dice", |_| {
                tried += 1;
                Ok::<_, ()>(())
            }),
            Ok(())
        );
        assert_eq!(tried, 1);
    }
}
