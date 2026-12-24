//! Calls for plugins (`diddy-plugins`): tells the plugin host about the user's call and the
//! names and keys of the people in it, changes plugins' settings, listens for the to-device
//! messages of the types the plugins listed, runs their timers and HTTP requests, and hands
//! the page, its messages and the watch view to [`crate::plugin_page`]. The rules are in
//! `diddy-plugins`, `call_people_model` and `plugin_page_model`; this is the glue, and plugin
//! code never runs on the UI thread here either.

use std::collections::{BTreeSet, HashMap};
use std::time::Duration;

use diddy_core::plugin_host::{CallDevice as CoreDevice, CallMessages, DeviceKeyChanges};
use diddy_plugins::manager::{Dispatch, PluginManager};
use diddy_plugins::{
    CallDevice, CallInfo, CallMessage, CallPeople, Effect, HttpResponse, Permission, PluginEvent,
    SettingValue,
};
use gpui::{App, AppContext as _, BorrowAppContext as _, Global, Task};

use crate::call_people_model::{Check, Lookup, People};
use crate::plugin_page_model::call_info;
use crate::plugins::legacy_watch_settings;
use crate::plugins::{self, Plugins};
use crate::state::AppState;
use crate::{plugin_page, settings};

#[derive(Default)]
struct PluginCalls {
    /// What the plugin host was told last.
    call: Option<CallInfo>,
    /// The account of the call.
    account: Option<String>,
    listener: Option<Listener>,
    /// Names and keys of the people in the call, while a plugin may ask for them.
    people: People,
    keys: Option<KeyWatch>,
    /// The timer of each plugin that asked for ticks.
    ticks: HashMap<String, Task<()>>,
}

struct Listener {
    types: BTreeSet<String>,
    account: String,
    _messages: CallMessages,
    _task: Task<()>,
}

/// Asks the people of the call again when device keys arrive.
struct KeyWatch {
    account: String,
    _changes: DeviceKeyChanges,
    _task: Task<()>,
}

impl Global for PluginCalls {}

/// Call after [`plugins::init`].
pub(crate) fn init(cx: &mut App) {
    cx.set_global(PluginCalls::default());
    cx.observe(&AppState::global(cx), |_, cx| sync(cx)).detach();
    if let Some(plugins) = Plugins::try_global(cx) {
        // A plugin switched on, installed or restarted during a call hears of it; one switched
        // off or removed loses its timer.
        cx.observe(&plugins, |plugins, cx| {
            let enabled: BTreeSet<String> = plugins
                .read(cx)
                .summaries()
                .iter()
                .filter(|p| p.enabled)
                .map(|p| p.id.clone())
                .collect();
            cx.update_global::<PluginCalls, _>(|calls, _| {
                calls.ticks.retain(|id, _| enabled.contains(id));
            });
            plugin_page::plugins_changed(cx);
            sync(cx);
            if cx.global::<PluginCalls>().call.is_some() {
                run(cx, PluginManager::sync_call).detach();
            }
        })
        .detach();
    }
    migrate_watch_settings(cx);
    sync(cx);
}

/// Sets the user's value of a plugin's setting off the UI thread; the plugin hears of it.
/// Resolves once it is stored (or refused, which is logged).
pub(crate) fn set_setting(
    plugin_id: String,
    key: String,
    value: SettingValue,
    cx: &mut App,
) -> Task<Vec<(String, Result<(), String>)>> {
    run(cx, move |manager| {
        manager
            .set_setting(&plugin_id, &key, value)
            .unwrap_or_else(|err| {
                tracing::warn!(plugin = %plugin_id, "cannot set {key}: {err:#}");
                Dispatch::default()
            })
    })
}

/// Watch together's choices from settings files before #758 become the built-in plugin's
/// settings, once: the old keys are not written again.
fn migrate_watch_settings(cx: &mut App) {
    let legacy = legacy_watch_settings(&settings::current(cx));
    if legacy.is_empty() {
        return;
    }
    let moved = run(cx, move |manager| {
        let mut dispatch = Dispatch::default();
        for (key, value) in legacy {
            match manager.set_setting(plugins::WATCH_TOGETHER, key, value) {
                Ok(told) => {
                    dispatch.actions.extend(told.actions);
                    dispatch.replies.extend(told.replies);
                }
                Err(err) => tracing::warn!("cannot keep the watch together choice {key}: {err:#}"),
            }
        }
        dispatch
    });
    cx.spawn(async move |cx| {
        moved.await;
        cx.update(|cx| {
            settings::edit(cx, |s| {
                s.watch_together_sponsorblock = None;
                s.watch_together_volume = None;
                s.watch_together_muted = None;
                s.watch_together_quality = None;
            });
        });
    })
    .detach();
}

/// The call the user is in, as plugins see it, and its account.
fn current_call(cx: &App) -> Option<(CallInfo, String)> {
    let state = AppState::global(cx);
    let state = state.read(cx);
    let session = state
        .calls
        .session
        .as_ref()
        .filter(|_| state.calls.live_audio().is_some())?;
    let call = call_info(&session.room_id, &state.session, &session.participants)?;
    Some((call, state.core().account_id()))
}

/// Whether an enabled plugin has the `call` permission.
fn any_call_plugin(cx: &App) -> bool {
    Plugins::try_global(cx).is_some_and(|plugins| {
        plugins
            .read(cx)
            .summaries()
            .iter()
            .any(|p| p.enabled && p.permissions.contains(&Permission::Call))
    })
}

/// The to-device types the enabled plugins with `call` listed.
fn listened_types(cx: &App) -> BTreeSet<String> {
    Plugins::try_global(cx)
        .map(|plugins| {
            plugins
                .read(cx)
                .summaries()
                .iter()
                .filter(|p| p.enabled && p.permissions.contains(&Permission::Call))
                .flat_map(|p| p.call_events.iter().cloned())
                .collect()
        })
        .unwrap_or_default()
}

/// Brings the plugin host and the message listener in line with the call.
fn sync(cx: &mut App) {
    let current = current_call(cx);
    let types = listened_types(cx);
    let core = AppState::global(cx).read(cx).core().clone();
    let changed = cx.update_global::<PluginCalls, _>(|calls, cx| {
        let (call, account) = match current {
            Some((call, account)) => (Some(call), Some(account)),
            None => (None, None),
        };
        let changed = calls.call != call || calls.account != account;
        if changed {
            let same_room = calls
                .call
                .as_ref()
                .zip(call.as_ref())
                .is_some_and(|(a, b)| a.room_id == b.room_id)
                && calls.account == account;
            if !same_room {
                calls.ticks.clear();
            }
            calls.call = call.clone();
            calls.account = account.clone();
        }
        let wanted = account.filter(|_| call.is_some() && !types.is_empty());
        let current_listener = calls
            .listener
            .as_ref()
            .map(|l| (l.account.clone(), l.types.clone()));
        if wanted.clone().map(|a| (a, types.clone())) != current_listener {
            calls.listener = wanted.map(|account| listen(&core, account, types, cx));
        }
        changed.then_some(call)
    });
    // Before `set_call`: what plugins can ask is in place when they hear of the call.
    sync_people(cx);
    if let Some(call) = changed {
        plugin_page::call_changed(call.as_ref(), cx);
        run(cx, move |manager| manager.set_call(call)).detach();
    }
}

/// Brings the names and keys plugins can ask about in line with the call. Nothing is looked
/// up while no plugin may ask.
fn sync_people(cx: &mut App) {
    let wanted = any_call_plugin(cx);
    let calls = cx.global::<PluginCalls>();
    let call = calls
        .call
        .clone()
        .zip(calls.account.clone())
        .filter(|_| wanted);
    let watched = calls.keys.as_ref().map(|keys| keys.account.clone());
    let account = call.as_ref().map(|(_, account)| account.clone());
    if watched != account {
        let keys = account.map(|account| watch_keys(account, cx));
        cx.global_mut::<PluginCalls>().keys = keys;
    }
    let check = cx.update_global::<PluginCalls, _>(|calls, _| {
        calls.people.set_call(
            call.as_ref()
                .map(|(call, account)| (account.as_str(), call)),
        )
    });
    store_people(cx);
    if let Some(check) = check {
        ask(check, cx);
    }
}

/// Hands what is known about the people to the plugin host. Here on the UI thread, so that it
/// arrives in order.
fn store_people(cx: &mut App) {
    let Some(plugins) = Plugins::try_global(cx) else {
        return;
    };
    let known = cx.global::<PluginCalls>().people.known().clone();
    plugins.read(cx).manager().set_call_people(known);
}

fn ask(check: Check, cx: &mut App) {
    let Some(room_id) = cx
        .global::<PluginCalls>()
        .call
        .as_ref()
        .map(|call| call.room_id.clone())
    else {
        return;
    };
    let request = AppState::global(cx).read(cx).core().call_people(
        room_id,
        check.users.clone(),
        check.devices.iter().map(core_device).collect(),
    );
    cx.spawn(async move |cx| match request.await {
        Ok(found) => {
            let answer = CallPeople {
                names: found.names.into_iter().collect(),
                encrypted: found
                    .reachable
                    .into_iter()
                    .map(|device| CallDevice {
                        user_id: device.user_id,
                        device_id: device.device_id,
                    })
                    .collect(),
            };
            cx.update(|cx| answered(&check, answer, cx));
        }
        Err(err) => tracing::warn!("cannot look at the people of the call: {err:#}"),
    })
    .detach();
}

fn answered(check: &Check, answer: CallPeople, cx: &mut App) {
    let (changed, lookup) =
        cx.update_global::<PluginCalls, _>(|calls, _| calls.people.answered(check, answer));
    store_people(cx);
    if changed {
        run(cx, PluginManager::call_people_changed).detach();
    }
    if let Some(lookup) = lookup {
        look_up(lookup, cx);
    }
}

fn look_up(lookup: Lookup, cx: &mut App) {
    let request = AppState::global(cx)
        .read(cx)
        .core()
        .fetch_device_keys(lookup.users.iter().cloned().collect());
    cx.spawn(async move |cx| {
        if let Err(err) = request.await {
            tracing::warn!("cannot fetch the keys of people in the call: {err:#}");
        }
        cx.update(|cx| {
            let check =
                cx.update_global::<PluginCalls, _>(|calls, _| calls.people.looked_up(&lookup));
            if let Some(check) = check {
                ask(check, cx);
            }
        });
    })
    .detach();
}

fn watch_keys(account: String, cx: &mut App) -> KeyWatch {
    let changes = AppState::global(cx).read(cx).core().device_key_changes();
    let receiver = changes.receiver();
    let task = cx.spawn(async move |cx| {
        while let Ok(users) = receiver.recv().await {
            cx.update(|cx| {
                let in_call = cx
                    .global::<PluginCalls>()
                    .call
                    .as_ref()
                    .is_some_and(|call| call.devices.iter().any(|d| users.contains(&d.user_id)));
                if !in_call {
                    return;
                }
                let check = cx.update_global::<PluginCalls, _>(|calls, _| calls.people.recheck());
                if let Some(check) = check {
                    ask(check, cx);
                }
            });
        }
    });
    KeyWatch {
        account,
        _changes: changes,
        _task: task,
    }
}

/// The interface language changed: plugins hear `settings-changed`.
pub(crate) fn language_changed(cx: &mut App) {
    if cx.has_global::<PluginCalls>() {
        run(cx, PluginManager::language_changed).detach();
    }
}

fn core_device(device: &CallDevice) -> CoreDevice {
    CoreDevice {
        user_id: device.user_id.clone(),
        device_id: device.device_id.clone(),
    }
}

fn listen(
    core: &diddy_core::Core,
    account: String,
    types: BTreeSet<String>,
    cx: &mut App,
) -> Listener {
    let messages = core.call_messages(types.iter().cloned().collect());
    let receiver = messages.receiver();
    let task = cx.spawn(async move |cx| {
        while let Ok(message) = receiver.recv().await {
            cx.update(|cx| {
                // Only people in the call speak to its plugins.
                let in_call = cx
                    .global::<PluginCalls>()
                    .call
                    .as_ref()
                    .is_some_and(|call| call.devices.iter().any(|d| d.user_id == message.sender));
                if in_call {
                    let event = PluginEvent::CallMessage(CallMessage {
                        event_type: message.event_type,
                        sender: message.sender,
                        content: message.content,
                    });
                    run(cx, move |manager| manager.dispatch_event(&event)).detach();
                }
            });
        }
    });
    Listener {
        types,
        account,
        _messages: messages,
        _task: task,
    }
}

/// Runs `deliver` against the plugin host off the UI thread, then carries out what the plugins
/// asked for. Resolves to their answers (for the user where they acted).
pub(crate) fn run(
    cx: &mut App,
    deliver: impl FnOnce(&PluginManager) -> Dispatch + Send + 'static,
) -> Task<Vec<(String, Result<(), String>)>> {
    let Some(plugins) = Plugins::try_global(cx) else {
        return Task::ready(Vec::new());
    };
    let manager = plugins.read(cx).manager().clone();
    let work = cx.background_spawn(async move { deliver(&manager) });
    cx.spawn(async move |cx| {
        let dispatch = work.await;
        cx.update(|cx| {
            let room = cx
                .global::<PluginCalls>()
                .call
                .as_ref()
                .map(|call| call.room_id.clone())
                .unwrap_or_default();
            plugins::perform(&room, dispatch.actions, cx);
            plugins.update(cx, |plugins, cx| plugins.reload(cx));
            dispatch.replies
        })
    })
}

/// Carries out an effect of the call world for `plugin_id` (see [`plugins::perform`]).
pub(crate) fn perform(plugin_id: &str, effect: Effect, cx: &mut App) {
    match effect {
        Effect::SendCallMessage {
            event_type,
            content,
            to,
        } => {
            let to = to.iter().map(core_device).collect();
            let send = AppState::global(cx)
                .read(cx)
                .core()
                .send_call_message(event_type, content, to);
            sent(send, cx);
        }
        Effect::SendEncryptedCallMessage {
            event_type,
            content,
            to,
        } => {
            let to = to.iter().map(core_device).collect();
            let send = AppState::global(cx)
                .read(cx)
                .core()
                .send_encrypted_call_message(event_type, content, to);
            sent(send, cx);
        }
        Effect::SetTicks(interval) => set_ticks(plugin_id, interval, cx),
        Effect::HttpGet { id, url } => fetch(plugin_id, id, url, cx),
        Effect::SetPage(html) => plugin_page::set_page(plugin_id, html, cx),
        Effect::PagePost(message) => plugin_page::post(plugin_id, message, cx),
        Effect::SetCallView(view) => plugin_page::set_view(plugin_id, *view, cx),
        Effect::SendMessage { .. } | Effect::Notify { .. } => {}
    }
}

fn sent(send: diddy_core::CoreFuture<()>, cx: &mut App) {
    crate::spawn_request(cx, async move {
        if let Err(err) = send.await {
            tracing::warn!("sending a plugin's call message failed: {err:#}");
        }
    })
    .detach();
}

fn set_ticks(plugin_id: &str, interval: Option<u32>, cx: &mut App) {
    let in_call = cx.global::<PluginCalls>().call.is_some();
    let timer = interval.filter(|_| in_call).map(|ms| {
        let id = plugin_id.to_owned();
        cx.spawn(async move |cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(u64::from(ms)))
                    .await;
                let id = id.clone();
                let tick = cx.update(|cx| run(cx, move |m| m.dispatch_to(&id, &PluginEvent::Tick)));
                tick.await;
            }
        })
    });
    cx.update_global::<PluginCalls, _>(|calls, _| match timer {
        Some(timer) => {
            calls.ticks.insert(plugin_id.to_owned(), timer);
        }
        None => {
            calls.ticks.remove(plugin_id);
        }
    });
}

fn fetch(plugin_id: &str, id: u64, url: String, cx: &mut App) {
    let hosts = Plugins::try_global(cx)
        .and_then(|plugins| {
            plugins
                .read(cx)
                .summaries()
                .iter()
                .find(|p| p.id == plugin_id)
                .map(|p| p.hosts.clone())
        })
        .unwrap_or_default();
    let request = AppState::global(cx)
        .read(cx)
        .core()
        .plugin_http_get(url, hosts);
    let plugin_id = plugin_id.to_owned();
    cx.spawn(async move |cx| {
        let result = request
            .await
            .map(|answer| HttpResponse {
                status: answer.status,
                body: answer.body,
            })
            .map_err(|err| format!("{err:#}"));
        let event = PluginEvent::HttpResponse { id, result };
        let answered = cx.update(|cx| run(cx, move |m| m.dispatch_to(&plugin_id, &event)));
        answered.await;
    })
    .detach();
}
