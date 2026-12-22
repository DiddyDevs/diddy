//! Names, the interface language and encrypted-only call messages, against the
//! sandbox. See `common` for how the test components are built.

mod common;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::*;
use diddy_plugins::{
    CallDevice, CallInfo, CallPeople, CommandInvocation, CommandReply, Effect, HostConfig, Limits,
    LoadedPlugin, Permission, RateLimiter, Runtime,
};

/// A command around `body`, which leaves a `result<_, string>` or a
/// `result<option<string>, string>` at 2048 and stores its answer at 512.
fn command(body: &str) -> String {
    format!(
        r#"
(data (i32.const 1100) "@al:x")
(data (i32.const 1110) "@no:x")
(data (i32.const 1120) "app.test")
(data (i32.const 1130) "{{}}")
(data (i32.const 1140) "AL")
(data (i32.const 1150) "@bo:x")
(data (i32.const 1160) "BO")
(func $answer (param $case i32) (param $ptr i32) (param $len i32)
  (i32.store8 (i32.const 512) (local.get $case))
  (i32.store (i32.const 516) (local.get $ptr))
  (i32.store (i32.const 520) (local.get $len)))
(func $to (param $user i32) (param $device i32)
  (i32.store (i32.const 1200) (local.get $user))
  (i32.store (i32.const 1204) (i32.const 5))
  (i32.store (i32.const 1208) (local.get $device))
  (i32.store (i32.const 1212) (i32.const 2)))
(func (export "on-command") (param i32 i32 i32 i32 i32 i32) (result i32)
  {body}
  (i32.const 512))
"#
    )
}

/// `failed(error)` or `handled`, from the `result<_, string>` at 2048.
const REPORT: &str = r#"
  (if (i32.load8_u (i32.const 2048))
    (then (call $answer (i32.const 2) (i32.load (i32.const 2052)) (i32.load (i32.const 2056))))
    (else (call $answer (i32.const 1) (i32.const 0) (i32.const 0))))"#;

fn send(function: &str, user: u32, device: u32) -> String {
    format!(
        r#"(call $to (i32.const {user}) (i32.const {device}))
  (call {function} (i32.const 1120) (i32.const 8) (i32.const 1130) (i32.const 2)
    (i32.const 1200) (i32.const 1) (i32.const 2048)){REPORT}"#
    )
}

fn send_al(function: &str) -> String {
    send(function, 1100, 1140)
}

/// `send(name)`, `handled` for none, `failed(error)`.
fn name_of(user: u32) -> String {
    format!(
        r#"(call $display_name (i32.const {user}) (i32.const 5) (i32.const 2048))
  (if (i32.load8_u (i32.const 2048))
    (then (call $answer (i32.const 2) (i32.load (i32.const 2052)) (i32.load (i32.const 2056))))
    (else (if (i32.load8_u (i32.const 2052))
      (then (call $answer (i32.const 0) (i32.load (i32.const 2056)) (i32.load (i32.const 2060))))
      (else (call $answer (i32.const 1) (i32.const 0) (i32.const 0))))))"#
    )
}

/// `send(device id)` of the first device when there is exactly one, `handled`
/// for any other number, `failed(error)`.
const ENCRYPTED: &str = r#"
  (call $encrypted_devices (i32.const 2048))
  (if (i32.load8_u (i32.const 2048))
    (then (call $answer (i32.const 2) (i32.load (i32.const 2052)) (i32.load (i32.const 2056))))
    (else (if (i32.eq (i32.load (i32.const 2056)) (i32.const 1))
      (then (call $answer (i32.const 0)
        (i32.load (i32.add (i32.load (i32.const 2052)) (i32.const 8)))
        (i32.load (i32.add (i32.load (i32.const 2052)) (i32.const 12)))))
      (else (call $answer (i32.const 1) (i32.const 0) (i32.const 0))))))"#;

const LANGUAGE: &str = r#"
  (call $language (i32.const 2048))
  (call $answer (i32.const 0) (i32.load (i32.const 2048)) (i32.load (i32.const 2052)))"#;

fn device(user: &str, device: &str) -> CallDevice {
    CallDevice {
        user_id: user.into(),
        device_id: device.into(),
    }
}

/// A call of `@me:x` with Al and Bo, whose keys are known only for Al.
fn config(permissions: &[Permission], dir: &tempfile::TempDir) -> HostConfig {
    let mut config = host_config(permissions, dir.path().join("s.json"), None);
    config.call_events = vec!["app.test".into()];
    config.call = Arc::new(Mutex::new(Some(CallInfo {
        room_id: "!r:x".into(),
        own_user_id: "@me:x".into(),
        own_device_id: "ME".into(),
        devices: vec![
            device("@me:x", "ME"),
            device("@al:x", "AL"),
            device("@bo:x", "BO"),
        ],
    })));
    config.people = Arc::new(Mutex::new(CallPeople {
        // "@no:x" left the call; the application may still know them.
        names: [("@al:x", "Al\u{7}ice"), ("@no:x", "Nobody")]
            .map(|(id, name)| (id.to_owned(), name.to_owned()))
            .into(),
        encrypted: [device("@al:x", "AL")].into(),
    }));
    config
}

fn load(runtime: &Runtime, body: &str, config: HostConfig) -> LoadedPlugin {
    let wasm = component(INIT_EMPTY, ON_MESSAGE_NOP, &command(body));
    runtime.load(&wasm, config).expect("load")
}

fn run(plugin: &mut LoadedPlugin) -> (CommandReply, Vec<Effect>) {
    plugin
        .on_command(&CommandInvocation {
            name: "probe".into(),
            args: String::new(),
            room_id: "!r:x".into(),
        })
        .expect("call")
}

fn probe(body: &str, permissions: &[Permission]) -> (CommandReply, Vec<Effect>) {
    let dir = tempfile::tempdir().expect("tempdir");
    let runtime = Runtime::new(Limits::default()).expect("runtime");
    run(&mut load(&runtime, body, config(permissions, &dir)))
}

fn failed(reply: &CommandReply, part: &str) -> bool {
    matches!(reply, CommandReply::Failed(message) if message.contains(part))
}

#[test]
fn what_is_about_the_call_needs_the_call_permission() {
    let others: Vec<_> = Permission::ALL
        .into_iter()
        .filter(|p| *p != Permission::Call)
        .collect();
    for body in [
        name_of(1100),
        ENCRYPTED.to_owned(),
        send_al("$send_encrypted"),
    ] {
        let (reply, effects) = probe(&body, &others);
        assert!(failed(&reply, "permission denied"), "{reply:?}");
        assert!(effects.is_empty());
    }
}

#[test]
fn a_name_is_given_for_somebody_in_the_call_only() {
    let (reply, _) = probe(&name_of(1100), &[Permission::Call]);
    assert_eq!(reply, CommandReply::Send("Alice".into()));
    // Known to the application, but not in the call.
    let (reply, _) = probe(&name_of(1110), &[Permission::Call]);
    assert_eq!(reply, CommandReply::Handled);
    // In the call, the name not known.
    let (reply, _) = probe(&name_of(1150), &[Permission::Call]);
    assert_eq!(reply, CommandReply::Handled);
}

#[test]
fn the_language_needs_no_permission() {
    let (reply, _) = probe(LANGUAGE, &[]);
    assert_eq!(reply, CommandReply::Send("en".into()));
}

#[test]
fn encrypted_devices_lists_those_with_keys() {
    let (reply, _) = probe(ENCRYPTED, &[Permission::Call]);
    assert_eq!(reply, CommandReply::Send("AL".into()));
}

#[test]
fn an_encrypted_message_goes_only_to_devices_that_can_be_encrypted_to() {
    let (reply, effects) = probe(&send_al("$send_encrypted"), &[Permission::Call]);
    assert_eq!(reply, CommandReply::Handled);
    assert_eq!(
        effects,
        [Effect::SendEncryptedCallMessage {
            event_type: "app.test".into(),
            content: "{}".into(),
            to: vec![device("@al:x", "AL")],
        }]
    );
    let to_bo = send("$send_encrypted", 1150, 1160);
    let (reply, effects) = probe(&to_bo, &[Permission::Call]);
    assert!(failed(&reply, "cannot be reached encrypted"), "{reply:?}");
    assert!(effects.is_empty());
    // Somebody who is not in the call at all, as with `send-call-message`.
    let (reply, effects) = probe(&send("$send_encrypted", 1110, 1140), &[Permission::Call]);
    assert!(failed(&reply, "not in the call"), "{reply:?}");
    assert!(effects.is_empty());
    // `send-call-message` still reaches a device without keys.
    let (reply, effects) = probe(&send("$send_call", 1150, 1160), &[Permission::Call]);
    assert_eq!(reply, CommandReply::Handled);
    assert!(matches!(
        effects.as_slice(),
        [Effect::SendCallMessage { .. }]
    ));
}

#[test]
fn both_ways_of_sending_share_one_budget() {
    let runtime = Runtime::new(Limits::default()).expect("runtime");
    for [first, second] in [
        ["$send_call", "$send_encrypted"],
        ["$send_encrypted", "$send_call"],
    ] {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut config = config(&[Permission::Call], &dir);
        config.call_limit = Arc::new(Mutex::new(RateLimiter::new(1, Duration::from_secs(60))));
        let mut one = load(&runtime, &send_al(first), config.clone());
        let mut two = load(&runtime, &send_al(second), config);
        assert_eq!(run(&mut one).0, CommandReply::Handled);
        let (reply, effects) = run(&mut two);
        assert!(failed(&reply, "rate limited"), "{reply:?}");
        assert!(effects.is_empty());
    }
}
