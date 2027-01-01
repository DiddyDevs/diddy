//! The watch together plugin that ships with Diddy (`assets/plugins`, built by
//! `cargo xtask plugins`), run in the real host: what it asks for on the
//! events of a call. Its rules are tested in `diddy-watch-together`; this
//! checks the WIT glue, the permissions and the routing of the manager.

mod common;

use common::builtin_dir;
use diddy_plugins::call_view::{ButtonPress, CallView, UiAction, check_call_view};
use diddy_plugins::manager::{Action, Dispatch, PluginManager};
use diddy_plugins::{
    Builtin, CallDevice, CallInfo, CallMessage, Effect, HttpResponse, Limits, PageReport,
    PluginEvent, SettingValue,
};

const WASM: &[u8] = include_bytes!("../../../assets/plugins/watch-together.wasm");
const MANIFEST: &[u8] = include_bytes!("../../../assets/plugins/watch-together.json");
const ID: &str = "dQw4w9WgXcQ";
const EVENT: &str = "app.diddy.watch_together";

fn device(user: &str, device: &str) -> CallDevice {
    CallDevice {
        user_id: user.into(),
        device_id: device.into(),
    }
}

fn call() -> CallInfo {
    CallInfo {
        room_id: "!r:x".into(),
        own_user_id: "@me:x".into(),
        own_device_id: "ME".into(),
        devices: vec![device("@me:x", "ME"), device("@al:x", "AL")],
    }
}

fn builtin() -> Builtin {
    Builtin::new(MANIFEST, WASM).expect("the manifest is valid")
}

/// A folder for a manager, with the plugin already compiled beside it.
fn folder() -> tempfile::TempDir {
    builtin_dir(&builtin())
}

fn manager(root: &std::path::Path) -> PluginManager {
    let builtin = builtin();
    PluginManager::with_builtins(root, Limits::default(), vec![builtin])
}

/// The user pressed `id` in the plugin's part of the call view.
fn press(id: &str, value: Option<String>) -> PluginEvent {
    PluginEvent::UiAction(UiAction {
        id: id.into(),
        value,
    })
}

fn view_of(effects: &[&Effect]) -> Option<CallView> {
    effects.iter().rev().find_map(|e| match e {
        Effect::SetCallView(view) => Some((**view).clone()),
        _ => None,
    })
}

fn effects(dispatch: &Dispatch) -> Vec<&Effect> {
    dispatch
        .actions
        .iter()
        .map(|a: &Action| &a.effect)
        .collect()
}

#[test]
fn the_plugin_ships_enabled_with_its_permissions() {
    let tmp = folder();
    let manager = manager(tmp.path());
    let summaries = manager.summaries();
    assert_eq!(summaries.len(), 1);
    assert!(summaries[0].built_in && summaries[0].enabled);
    assert_eq!(summaries[0].call_events, [EVENT]);
    assert_eq!(summaries[0].hosts, ["sponsor.ajay.app"]);
    assert_eq!(summaries[0].frame_hosts, ["www.youtube-nocookie.com"]);
    assert!(
        summaries[0]
            .permissions
            .contains(&diddy_plugins::Permission::Page)
    );
    assert!(manager.uninstall("watch-together").is_err());
}

#[test]
fn a_call_with_a_video_runs_through_the_plugin() {
    let tmp = folder();
    let manager = manager(tmp.path());

    // The call starts: the page, ticks, and a request for the video of the others.
    let started = manager.set_call(Some(call()));
    let started = effects(&started);
    assert!(started.iter().any(|e| matches!(e,
        Effect::SetPage(html) if html.contains("diddy.js") && html.contains("<iframe"))));
    assert!(
        started.contains(&&Effect::SetTicks(Some(500))),
        "{started:?}"
    );
    assert!(started.iter().any(|e| matches!(e,
        Effect::SendCallMessage { event_type, to, .. }
            if event_type == EVENT && to == &[device("@al:x", "AL")])));

    // A text that is no link is refused for the user to read.
    let refused = manager.dispatch_to(
        "watch-together",
        &press("start", Some("https://example.org".into())),
    );
    assert_eq!(
        refused.replies,
        [(
            "Watch together".to_owned(),
            Err("That is not a link to a YouTube video.".to_owned())
        )]
    );

    // A video starts for everybody.
    let start = manager.dispatch_to(
        "watch-together",
        &press(
            "start",
            Some(format!("https://www.youtube.com/watch?v={ID}&t=1m")),
        ),
    );
    assert_eq!(start.replies[0].1, Ok(()));
    let start = effects(&start);
    assert!(start.iter().any(|e| matches!(e,
        Effect::PagePost(message) if message.contains(r#""cmd":"load""#)
            && message.contains(&format!("/embed/{ID}?"))
            && message.contains("start=60"))));
    let state = start
        .iter()
        .find_map(|e| match e {
            Effect::SendCallMessage { content, .. } => Some(content.clone()),
            _ => None,
        })
        .expect("the state goes to the call");
    assert!(state.contains(r#""kind":"state""#) && state.contains(ID));
    let view = view_of(&start).expect("the view shows the video");
    let panel = view.panel.as_ref().expect("a panel with the page");
    assert!(panel.page.is_some());
    assert_eq!(panel.title, "Watch together");
    assert!(view.button.as_ref().unwrap().lit);
    // What the plugin describes passes the host's checks (the effect would not exist else),
    // also against its own settings.
    let settings = manager.summaries()[0]
        .settings
        .iter()
        .map(|s| (s.spec.id.clone(), s.value.clone()))
        .collect::<Vec<_>>();
    assert_eq!(check_call_view(&view, &settings), Ok(()));

    // The page reports in and gets the video, told its origin; a tick keeps it in line.
    let connected = manager.dispatch_to(
        "watch-together",
        &PluginEvent::Page(PageReport::Connected("http://127.0.0.1:9".into())),
    );
    assert!(effects(&connected).iter().any(|e| matches!(e,
        Effect::PagePost(message) if message.contains(r#""cmd":"load""#)
            && message.contains("origin=http%3A%2F%2F127.0.0.1%3A9"))));
    let tick = manager.dispatch_to("watch-together", &PluginEvent::Tick);
    assert_eq!(tick.replies[0].1, Ok(()));

    // The call view and the page follow the interface's language. Only this test reads texts,
    // so switching it for the process disturbs no other.
    diddy_i18n::select("de");
    let german = manager.language_changed();
    diddy_i18n::select("en");
    let german = effects(&german);
    assert!(german.iter().any(|e| matches!(e,
        Effect::PagePost(message) if message.contains(r#""cmd":"texts""#)
            && message.contains(r#""lang":"de""#))));
    let view = view_of(&german).expect("a view in German");
    assert_eq!(view.panel.expect("the panel").title, "Zusammen schauen");
    let english = manager.language_changed();
    let view = view_of(&effects(&english)).expect("a view in English");
    assert_eq!(view.panel.expect("the panel").title, "Watch together");

    // Somebody asks for the state: answered to them.
    let request = manager.dispatch_event(&PluginEvent::CallMessage(CallMessage {
        event_type: EVENT.into(),
        sender: "@al:x".into(),
        content: r#"{"v":1,"kind":"request","room_id":"!r:x"}"#.into(),
    }));
    assert!(effects(&request).iter().any(|e| matches!(e,
        Effect::SendCallMessage { to, .. } if to == &[device("@al:x", "AL")])));

    // Closing it for me hides it; the end of the call unloads and stops the ticks.
    let closed = manager.dispatch_to("watch-together", &press("close", None));
    let view = view_of(&effects(&closed)).expect("a new view");
    assert!(view.panel.is_none());
    assert_eq!(
        view.button.unwrap().press,
        ButtonPress::Action("reopen".into())
    );
    let ended = manager.set_call(None);
    let ended = effects(&ended);
    assert!(ended.contains(&&Effect::SetTicks(None)));
    assert!(ended.contains(&&Effect::PagePost(r#"{"cmd":"unload"}"#.into())));
}

#[test]
fn sponsorblock_asks_only_its_host_and_gets_the_answer() {
    let tmp = folder();
    let manager = manager(tmp.path());
    manager
        .set_setting("watch-together", "sponsorblock", SettingValue::Toggle(true))
        .expect("a setting of the plugin");
    manager.set_call(Some(call()));
    let start = manager.dispatch_to("watch-together", &press("start", Some(ID.into())));
    let (id, url) = effects(&start)
        .iter()
        .find_map(|e| match e {
            Effect::HttpGet { id, url } => Some((*id, url.clone())),
            _ => None,
        })
        .expect("segments are fetched");
    assert!(url.starts_with("https://sponsor.ajay.app/api/skipSegments/"));
    let answer = manager.dispatch_to(
        "watch-together",
        &PluginEvent::HttpResponse {
            id,
            result: Ok(HttpResponse {
                status: 200,
                body: "[]".into(),
            }),
        },
    );
    assert_eq!(answer.replies[0].1, Ok(()));
}

#[test]
fn settings_are_checked_kept_and_told() {
    let tmp = folder();
    let manager = manager(tmp.path());
    let summary = &manager.summaries()[0];
    let ids: Vec<&str> = summary
        .settings
        .iter()
        .map(|s| s.spec.id.as_str())
        .collect();
    assert_eq!(ids, ["sponsorblock", "volume", "muted", "quality"]);
    assert_eq!(summary.settings[1].value, SettingValue::Number(80));

    assert!(
        manager
            .set_setting("watch-together", "nope", SettingValue::Toggle(true))
            .is_err()
    );
    assert!(
        manager
            .set_setting("watch-together", "volume", SettingValue::Toggle(true))
            .is_err()
    );
    assert!(
        manager
            .set_setting(
                "watch-together",
                "quality",
                SettingValue::Choice("hd4320".into())
            )
            .is_err()
    );
    // Nobody to tell yet: the plugin reads its settings when a call starts it.
    let early = manager
        .set_setting("watch-together", "muted", SettingValue::Toggle(true))
        .expect("set");
    assert!(early.replies.is_empty() && !manager.engine_started());
    // The plugin hears of a change (and reads its settings without failing).
    manager.set_call(Some(call()));
    let changed = manager
        .set_setting("watch-together", "volume", SettingValue::Number(400))
        .expect("set");
    assert_eq!(changed.replies[0].1, Ok(()));
    // Clamped, and kept by a new manager.
    drop(manager);
    let again = self::manager(tmp.path());
    assert_eq!(
        again.summaries()[0].settings[1].value,
        SettingValue::Number(100)
    );
    // The same value again tells nobody.
    let same = again
        .set_setting("watch-together", "volume", SettingValue::Number(100))
        .expect("set");
    assert!(same.replies.is_empty());

    // In a call the plugin keeps working with the new values.
    again.set_call(Some(call()));
    let muted = again
        .set_setting("watch-together", "muted", SettingValue::Toggle(false))
        .expect("set");
    assert_eq!(muted.replies[0].1, Ok(()));
}

#[test]
fn a_switched_off_plugin_hears_nothing() {
    let tmp = folder();
    let manager = manager(tmp.path());
    manager.set_enabled("watch-together", false).expect("off");
    assert!(manager.set_call(Some(call())).actions.is_empty());
    let start = manager.dispatch_to("watch-together", &press("start", Some(ID.into())));
    assert!(start.replies.is_empty());
}

#[test]
fn page_reports_and_identical_actions_only_reach_their_owner() {
    let tmp = folder();
    let watch = Builtin::new(MANIFEST, WASM).unwrap();
    // Two instances of the shipped component, even with the same display name.
    let mut other = watch.clone();
    other.manifest.id = "games".into();
    let manager = PluginManager::with_builtins(tmp.path(), Limits::default(), vec![watch, other]);
    manager.set_call(Some(call()));
    let start = press("start", Some(ID.into()));
    let connected = PluginEvent::Page(PageReport::Connected("http://127.0.0.1:9".into()));
    for id in ["watch-together", "games"] {
        for event in [&start, &connected] {
            let dispatch = manager.dispatch_to(id, event);
            assert_eq!(dispatch.replies.len(), 1);
            assert!(
                dispatch
                    .actions
                    .iter()
                    .any(|a| matches!(a.effect, Effect::PagePost(_)))
            );
            assert!(dispatch.actions.iter().all(|a| a.plugin_id == id));
            assert!(manager.dispatch_event(event).replies.is_empty());
        }
    }
    manager.set_enabled("games", false).unwrap();
    assert!(manager.dispatch_to("games", &connected).replies.is_empty());
    assert!(
        !manager
            .dispatch_to("watch-together", &connected)
            .actions
            .is_empty()
    );
    // CallStarted for games must not be mistaken for the answer to this dialog.
    manager.set_enabled("games", true).unwrap();
    let refused = manager.dispatch_to("watch-together", &press("start", Some("bad".into())));
    assert!(matches!(refused.replies.as_slice(), [(_, Err(_))]));
}

#[test]
fn a_broken_page_plugin_does_not_take_another_plugins_button() {
    let tmp = folder();
    let watch = Builtin::new(MANIFEST, WASM).unwrap();
    let mut broken = watch.clone();
    broken.manifest.id = "broken".into();
    broken.wasm = b"invalid component";
    let manager = PluginManager::with_builtins(tmp.path(), Limits::default(), vec![watch, broken]);
    let started = manager.set_call(Some(call()));
    assert!(started.replies.iter().any(|(_, answer)| answer.is_err()));
    let start = manager.dispatch_to("watch-together", &press("start", Some(ID.into())));
    assert!(matches!(start.replies.as_slice(), [(_, Ok(()))]));
    assert!(view_of(&effects(&start)).unwrap().panel.is_some());
}
