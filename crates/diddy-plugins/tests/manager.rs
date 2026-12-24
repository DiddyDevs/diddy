//! The manager: installing, routing events to plugins and surviving crashes.

mod common;

use std::fs;
use std::path::{Path, PathBuf};

use common::*;
use diddy_plugins::manager::{CommandOutcome, MAX_CONSECUTIVE_FAULTS, PluginManager, PluginStatus};
use diddy_plugins::{CallInfo, CallPeople, Effect, Limits};

/// A plugin folder as a user would pick it, holding `wasm`.
fn source(parent: &Path, permissions: &str, wasm: &[u8]) -> PathBuf {
    let dir = parent.join("source");
    fs::create_dir_all(&dir).expect("mkdir");
    fs::write(
        dir.join("plugin.json"),
        format!(
            r#"{{"id":"test","name":"Test","version":"1.0.0","author":"Ada","entry":"test.wasm","permissions":[{permissions}]}}"#
        ),
    )
    .expect("manifest");
    fs::write(dir.join("test.wasm"), wasm).expect("wasm");
    dir
}

fn manager(root: &Path) -> PluginManager {
    PluginManager::new(root.join("plugins"), Limits::default())
}

fn install(manager: &PluginManager, source: &Path) {
    let candidate = manager.inspect(source).expect("inspect");
    manager.install(&candidate).expect("install");
}

#[test]
fn an_installed_plugin_handles_its_command_until_it_is_switched_off() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let manager = manager(tmp.path());
    let wasm = component(INIT_SHRUG, ON_MESSAGE_NOP, ON_COMMAND_ECHO_ARGS);
    install(&manager, &source(tmp.path(), r#""commands""#, &wasm));

    assert!(manager.has_command("shrug"));
    assert_eq!(
        manager.run_command("!r:x", "shrug", "  well  "),
        CommandOutcome::Send {
            body: "well".into(),
            actions: Vec::new()
        }
    );
    assert_eq!(
        manager.run_command("!r:x", "other", ""),
        CommandOutcome::Unknown
    );

    manager.set_enabled("test", false).expect("disable");
    assert!(!manager.has_command("shrug"));
    assert_eq!(
        manager.run_command("!r:x", "shrug", ""),
        CommandOutcome::Unknown
    );
    assert_eq!(manager.summaries()[0].status, PluginStatus::Disabled);

    manager.set_enabled("test", true).expect("enable");
    assert!(manager.has_command("shrug"));

    manager.uninstall("test").expect("uninstall");
    assert!(manager.summaries().is_empty());
    assert!(!manager.has_command("shrug"));
}

#[test]
fn activate_registers_the_commands_of_plugins_already_on_disk() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let wasm = component(INIT_SHRUG, ON_MESSAGE_NOP, ON_COMMAND_HANDLED);
    install(
        &manager(tmp.path()),
        &source(tmp.path(), r#""commands""#, &wasm),
    );

    let restarted = manager(tmp.path());
    assert!(!restarted.has_command("shrug"), "nothing is loaded yet");
    restarted.activate();
    assert!(restarted.has_command("shrug"));
}

#[test]
fn the_engine_starts_only_for_a_plugin_that_has_something_to_do() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let wasm = component(INIT_EMPTY, ON_MESSAGE_NOP, ON_COMMAND_HANDLED);
    let sources = tmp.path().join("call");
    install(&manager(tmp.path()), &source(&sources, r#""call""#, &wasm));

    // Only a call needs this one: starting Diddy must not pay for it.
    let restarted = manager(tmp.path());
    restarted.activate();
    assert!(!restarted.engine_started());
    assert_eq!(restarted.summaries()[0].status, PluginStatus::Enabled);

    let reader = tmp.path().join("reader");
    install(&restarted, &source(&reader, r#""read-messages""#, &wasm));
    let again = manager(tmp.path());
    assert!(!again.engine_started(), "nothing is loaded yet");
    again.activate();
    assert!(again.engine_started());
}

#[test]
fn a_plugin_for_calls_goes_after_the_call_and_comes_back_with_the_next() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let wasm = component(INIT_EMPTY, ON_MESSAGE_NOP, ON_COMMAND_HANDLED);
    let sources = tmp.path().join("call");
    install(&manager(tmp.path()), &source(&sources, r#""call""#, &wasm));
    let manager = manager(tmp.path());
    let call = || {
        Some(CallInfo {
            room_id: "!r:x".into(),
            own_user_id: "@me:x".into(),
            own_device_id: "ME".into(),
            devices: Vec::new(),
        })
    };

    assert_eq!(manager.set_call(call()).replies.len(), 1);
    assert!(!manager.has_idle());
    manager.release_idle();
    assert!(manager.engine_started(), "the call needs it");

    manager.set_call(None);
    assert!(manager.has_idle());
    manager.release_idle();
    assert!(!manager.engine_started() && !manager.has_idle());

    // The next call loads it again and tells it.
    assert_eq!(manager.set_call(call()).replies.len(), 1);
    assert!(manager.engine_started());
}

#[test]
fn a_plugin_is_compiled_once_and_works_without_the_cache_too() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let wasm = component(INIT_SHRUG, ON_MESSAGE_NOP, ON_COMMAND_ECHO_ARGS);
    install(
        &manager(tmp.path()),
        &source(tmp.path(), r#""commands""#, &wasm),
    );
    let folder = tmp.path().join("plugins-compiled");
    let compiled = || {
        let mut files = Vec::new();
        let mut folders = vec![folder.clone()];
        while let Some(folder) = folders.pop() {
            for entry in fs::read_dir(folder).expect("cache folder").flatten() {
                match entry.path() {
                    path if path.is_dir() => folders.push(path),
                    path => files.push(path),
                }
            }
        }
        files.retain(|path| path.extension().is_none());
        files
    };
    let echoes = |manager: &PluginManager| {
        manager.activate();
        manager.run_command("!r:x", "shrug", "well")
            == CommandOutcome::Send {
                body: "well".into(),
                actions: Vec::new(),
            }
    };
    let first = compiled();
    assert_eq!(first.len(), 1);
    assert!(echoes(&manager(tmp.path())));
    assert_eq!(compiled(), first, "loaded from the cache");

    // A damaged file is compiled again.
    fs::write(&first[0], b"not a compiled plugin").expect("write");
    assert!(echoes(&manager(tmp.path())));

    // A folder that cannot be used costs time, not the plugin. In another profile: wasmtime
    // still writes to this one in the background.
    let other = tempfile::tempdir().expect("tempdir");
    fs::write(other.path().join("plugins-compiled"), b"in the way").expect("write");
    install(
        &manager(other.path()),
        &source(other.path(), r#""commands""#, &wasm),
    );
    assert!(echoes(&manager(other.path())));
}

#[cfg(unix)]
#[test]
fn only_the_user_can_change_compiled_plugins() {
    use std::os::unix::fs::PermissionsExt as _;
    let tmp = tempfile::tempdir().expect("tempdir");
    let wasm = component(INIT_SHRUG, ON_MESSAGE_NOP, ON_COMMAND_HANDLED);
    install(
        &manager(tmp.path()),
        &source(tmp.path(), r#""commands""#, &wasm),
    );
    let folder = fs::metadata(tmp.path().join("plugins-compiled")).expect("cache folder");
    assert_eq!(folder.permissions().mode() & 0o777, 0o700);
}

#[test]
fn a_plugin_with_commands_is_never_idle() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let manager = manager(tmp.path());
    let wasm = component(INIT_SHRUG, ON_MESSAGE_NOP, ON_COMMAND_HANDLED);
    install(&manager, &source(tmp.path(), r#""commands""#, &wasm));
    assert!(!manager.has_idle());
    manager.release_idle();
    assert!(manager.engine_started());
}

#[test]
fn messages_only_reach_plugins_that_may_read_them() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let manager = manager(tmp.path());
    let wasm = component(INIT_EMPTY, ON_MESSAGE_SEND_SEEN, ON_COMMAND_HANDLED);

    install(&manager, &source(tmp.path(), r#""send-messages""#, &wasm));
    assert!(manager.dispatch_message(&message("!r:x", "hi")).is_empty());

    install(
        &manager,
        &source(tmp.path(), r#""send-messages","read-messages""#, &wasm),
    );
    let actions = manager.dispatch_message(&message("!r:x", "hi"));
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0].plugin_id, "test");
    assert_eq!(actions[0].plugin_name, "Test");
    assert_eq!(
        actions[0].effect,
        Effect::SendMessage {
            room_id: "!r:x".into(),
            body: "seen".into()
        }
    );
}

#[test]
fn a_crashing_plugin_is_restarted_and_then_switched_off() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let manager = manager(tmp.path());
    let wasm = component(INIT_SHRUG, ON_MESSAGE_NOP, ON_COMMAND_UNREACHABLE);
    install(&manager, &source(tmp.path(), r#""commands""#, &wasm));

    for attempt in 1..=MAX_CONSECUTIVE_FAULTS {
        assert!(
            manager.has_command("shrug"),
            "still registered before attempt {attempt}"
        );
        assert!(matches!(
            manager.run_command("!r:x", "shrug", ""),
            CommandOutcome::Failed { .. }
        ));
        let summary = &manager.summaries()[0];
        let off = attempt == MAX_CONSECUTIVE_FAULTS;
        assert_eq!(summary.enabled, !off);
        assert!(matches!(
            &summary.status,
            PluginStatus::Crashed { disabled, .. } if *disabled == off
        ));
    }
    assert!(!manager.has_command("shrug"));

    // The switch is remembered, and the user can flip it back.
    let restarted = self::manager(tmp.path());
    assert!(!restarted.summaries()[0].enabled);
    manager.set_enabled("test", true).expect("enable");
    assert!(manager.has_command("shrug"));
    assert_eq!(manager.summaries()[0].status, PluginStatus::Enabled);
}

#[test]
fn reinstalling_replaces_the_running_code_even_with_the_same_manifest() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let manager = manager(tmp.path());
    let echo = component(INIT_SHRUG, ON_MESSAGE_NOP, ON_COMMAND_ECHO_ARGS);
    install(&manager, &source(tmp.path(), r#""commands""#, &echo));
    assert!(matches!(
        manager.run_command("!r:x", "shrug", "a"),
        CommandOutcome::Send { .. }
    ));

    let handled = component(INIT_SHRUG, ON_MESSAGE_NOP, ON_COMMAND_HANDLED);
    install(&manager, &source(tmp.path(), r#""commands""#, &handled));
    assert_eq!(
        manager.run_command("!r:x", "shrug", "a"),
        CommandOutcome::Handled {
            actions: Vec::new()
        }
    );
}

#[test]
fn a_broken_plugin_file_is_reported_not_fatal() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let manager = manager(tmp.path());
    install(
        &manager,
        &source(tmp.path(), r#""commands""#, b"\0asm\x01\0\0\0"),
    );
    assert!(matches!(
        manager.summaries()[0].status,
        PluginStatus::Crashed {
            disabled: false,
            ..
        }
    ));
    assert!(manager.commands().is_empty());
}

#[test]
fn a_plugin_whose_manifest_stopped_being_valid_is_broken_and_can_be_removed() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let manager = manager(tmp.path());
    let wasm = component(INIT_SHRUG, ON_MESSAGE_NOP, ON_COMMAND_HANDLED);
    install(&manager, &source(tmp.path(), r#""commands""#, &wasm));
    assert!(manager.has_command("shrug"));

    let installed = tmp.path().join("plugins").join("test");
    fs::write(installed.join("plugin.json"), "not json").expect("write");
    manager.refresh();
    let summary = &manager.summaries()[0];
    assert_eq!(summary.id, "test");
    assert!(matches!(summary.status, PluginStatus::Broken { .. }));
    assert!(!summary.enabled && summary.permissions.is_empty());
    assert!(!manager.has_command("shrug"));
    assert!(manager.set_enabled("test", true).is_err());

    manager.uninstall("test").expect("uninstall");
    assert!(manager.summaries().is_empty());
    assert!(!installed.exists());
}

#[test]
fn plugins_hear_when_the_people_of_the_call_or_the_language_change() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let wasm = component(INIT_EMPTY, ON_MESSAGE_NOP, ON_COMMAND_HANDLED);
    install(
        &manager(tmp.path()),
        &source(tmp.path(), r#""call""#, &wasm),
    );
    let manager = manager(tmp.path());

    // Not loaded yet: there is nobody to tell.
    assert!(manager.language_changed().replies.is_empty());
    assert!(manager.call_people_changed().replies.is_empty());

    let call = CallInfo {
        room_id: "!r:x".into(),
        own_user_id: "@me:x".into(),
        own_device_id: "ME".into(),
        devices: Vec::new(),
    };
    assert_eq!(manager.set_call(Some(call)).replies.len(), 1);
    manager.set_call_people(CallPeople::default());
    // `call-devices` and `settings-changed` again, to the running plugin.
    assert_eq!(manager.call_people_changed().replies.len(), 1);
    assert_eq!(manager.language_changed().replies.len(), 1);

    manager.set_call(None);
    assert!(manager.call_people_changed().replies.is_empty());
}
