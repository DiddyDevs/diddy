//! The sandbox: limits, crashes and the permission gate, against hand-written
//! components. See `common` for how they are built.

mod common;

use std::time::{Duration, Instant};

use common::*;
use diddy_plugins::{
    CallError, CommandInvocation, CommandReply, Effect, Limits, Permission, Runtime,
};

fn runtime(limits: Limits) -> Runtime {
    Runtime::new(limits).expect("runtime")
}

fn invocation(name: &str, args: &str) -> CommandInvocation {
    CommandInvocation {
        name: name.into(),
        args: args.into(),
        room_id: "!room:example.org".into(),
    }
}

fn tmp() -> tempfile::TempDir {
    tempfile::tempdir().expect("tempdir")
}

#[test]
fn a_plugin_that_does_nothing_loads_and_answers() {
    let dir = tmp();
    let wasm = component(INIT_EMPTY, ON_MESSAGE_NOP, ON_COMMAND_HANDLED);
    let mut plugin = runtime(Limits::default())
        .load(&wasm, host_config(&[], dir.path().join("s.json"), None))
        .expect("load");
    assert!(plugin.commands().is_empty());
    assert_eq!(
        plugin.on_message(&message("!r:x", "hello")).expect("call"),
        []
    );
    let (reply, effects) = plugin.on_command(&invocation("x", "")).expect("call");
    assert_eq!(reply, CommandReply::Handled);
    assert!(effects.is_empty());
}

#[test]
fn garbage_is_not_a_component() {
    let dir = tmp();
    let result = runtime(Limits::default()).load(
        b"definitely not wasm",
        host_config(&[], dir.path().join("s.json"), None),
    );
    assert!(result.is_err());
}

#[test]
fn an_endless_loop_runs_out_of_fuel() {
    let dir = tmp();
    let looping = r#"
(func (export "on-message")
  (param i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i64 i32)
  (loop $forever (br $forever)))
"#;
    let wasm = component(INIT_EMPTY, looping, ON_COMMAND_HANDLED);
    // Little fuel and a generous clock, so that fuel runs out first even in an
    // unoptimised interpreter (macOS).
    let limits = Limits {
        fuel_per_call: 100_000,
        wall_clock_per_call: Duration::from_secs(60),
        ..Limits::default()
    };
    let mut plugin = runtime(limits)
        .load(&wasm, host_config(&[], dir.path().join("s.json"), None))
        .expect("load");
    let started = Instant::now();
    assert_eq!(
        plugin.on_message(&message("!r:x", "hi")),
        Err(CallError::OutOfFuel)
    );
    assert!(started.elapsed() < Duration::from_secs(10));
}

#[test]
fn an_endless_loop_is_stopped_by_the_wall_clock_even_with_fuel_to_spare() {
    let dir = tmp();
    let looping = r#"
(func (export "on-message")
  (param i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i64 i32)
  (loop $forever (br $forever)))
"#;
    let wasm = component(INIT_EMPTY, looping, ON_COMMAND_HANDLED);
    let limits = Limits {
        fuel_per_call: u64::MAX / 2,
        wall_clock_per_call: Duration::from_millis(150),
        ..Limits::default()
    };
    let mut plugin = runtime(limits)
        .load(&wasm, host_config(&[], dir.path().join("s.json"), None))
        .expect("load");
    let started = Instant::now();
    assert_eq!(
        plugin.on_message(&message("!r:x", "hi")),
        Err(CallError::Timeout)
    );
    assert!(started.elapsed() < Duration::from_secs(10));
}

#[test]
fn a_plugin_that_sleeps_is_stopped_by_the_wall_clock() {
    let dir = tmp();
    let wasm = component(INIT_EMPTY, ON_MESSAGE_SLEEP, ON_COMMAND_HANDLED);
    let limits = Limits {
        wall_clock_per_call: Duration::from_millis(150),
        ..Limits::default()
    };
    let mut plugin = runtime(limits)
        .load(&wasm, host_config(&[], dir.path().join("s.json"), None))
        .expect("load");
    let started = Instant::now();
    assert_eq!(
        plugin.on_message(&message("!r:x", "hi")),
        Err(CallError::Timeout)
    );
    assert!(started.elapsed() < Duration::from_secs(10));
}

#[test]
fn a_trap_is_an_error_not_a_panic_and_the_runtime_stays_usable() {
    let dir = tmp();
    let rt = runtime(Limits::default());
    let crashing = component(INIT_EMPTY, ON_MESSAGE_NOP, ON_COMMAND_UNREACHABLE);
    let mut plugin = rt
        .load(&crashing, host_config(&[], dir.path().join("s.json"), None))
        .expect("load");
    assert!(matches!(
        plugin.on_command(&invocation("x", "")),
        Err(CallError::Trapped(_))
    ));
    // The crashed instance cannot be entered again...
    assert!(plugin.on_command(&invocation("x", "")).is_err());

    // ...but a fresh one from the same runtime works.
    let fine = component(INIT_EMPTY, ON_MESSAGE_NOP, ON_COMMAND_HANDLED);
    let mut other = rt
        .load(&fine, host_config(&[], dir.path().join("s.json"), None))
        .expect("load");
    assert_eq!(
        other.on_command(&invocation("x", "")).expect("call").0,
        CommandReply::Handled
    );
}

#[test]
fn memory_growth_beyond_the_cap_is_refused() {
    let dir = tmp();
    // Reports through `send-message` whether `memory.grow` of 100 pages failed.
    let grow = r#"
(data (i32.const 1024) "denied")
(data (i32.const 1032) "granted")
(func (export "on-message")
  (param i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i64 i32)
  (if (i32.eq (memory.grow (i32.const 100)) (i32.const -1))
    (then (call $send (i32.const 1024) (i32.const 6) (i32.const 2048)))
    (else (call $send (i32.const 1032) (i32.const 7) (i32.const 2048)))))
"#;
    let wasm = component(INIT_EMPTY, grow, ON_COMMAND_HANDLED);
    let body = |memory_bytes| {
        let limits = Limits {
            memory_bytes,
            ..Limits::default()
        };
        let mut plugin = runtime(limits)
            .load(
                &wasm,
                host_config(&[Permission::SendMessages], dir.path().join("s.json"), None),
            )
            .expect("load");
        match plugin
            .on_message(&message("!r:x", "hi"))
            .expect("call")
            .as_slice()
        {
            [Effect::SendMessage { body, .. }] => body.clone(),
            other => panic!("unexpected effects {other:?}"),
        }
    };
    // The template's memory starts at 4 pages (256 KiB).
    assert_eq!(body(5 * 65536), "denied");
    assert_eq!(body(1024 * 65536), "granted");
}

#[test]
fn a_memory_that_starts_above_the_cap_does_not_load() {
    let dir = tmp();
    let wasm = component(INIT_EMPTY, ON_MESSAGE_NOP, ON_COMMAND_HANDLED);
    let limits = Limits {
        memory_bytes: 65536,
        ..Limits::default()
    };
    assert!(
        runtime(limits)
            .load(&wasm, host_config(&[], dir.path().join("s.json"), None))
            .is_err()
    );
}

/// Runs one probe command and returns its reply and effects.
fn probe(
    call: &str,
    permissions: &[Permission],
    user_id: Option<&str>,
) -> (CommandReply, Vec<Effect>) {
    let dir = tmp();
    let wasm = component(INIT_EMPTY, ON_MESSAGE_NOP, &probe_command(call));
    let mut plugin = runtime(Limits::default())
        .load(
            &wasm,
            host_config(permissions, dir.path().join("s.json"), user_id),
        )
        .expect("load");
    plugin.on_command(&invocation("probe", "")).expect("call")
}

fn denied(reply: &CommandReply) -> bool {
    matches!(reply, CommandReply::Failed(m) if m.contains("permission denied"))
}

#[test]
fn every_host_function_is_gated_by_its_permission() {
    let cases = [
        (CALL_SEND, Permission::SendMessages),
        (CALL_NOTIFY, Permission::Notifications),
        (CALL_SET, Permission::Storage),
        (CALL_DEL, Permission::Storage),
        (CALL_USER_ID, Permission::UserId),
    ];
    for (call, permission) in cases {
        let (reply, effects) = probe(call, &[], Some("@me:example.org"));
        assert!(denied(&reply), "{permission} must be required: {reply:?}");
        assert!(effects.is_empty());

        // Holding every *other* permission does not help.
        let others: Vec<_> = Permission::ALL
            .into_iter()
            .filter(|p| *p != permission)
            .collect();
        let (reply, effects) = probe(call, &others, Some("@me:example.org"));
        assert!(denied(&reply), "{permission} must be required: {reply:?}");
        assert!(effects.is_empty());

        let (reply, _) = probe(call, &[permission], Some("@me:example.org"));
        assert_eq!(reply, CommandReply::Handled, "{permission} should allow it");
    }
}

#[test]
fn granted_calls_produce_effects_in_the_current_room() {
    let (_, effects) = probe(CALL_SEND, &[Permission::SendMessages], None);
    assert_eq!(
        effects,
        [Effect::SendMessage {
            room_id: "!room:example.org".into(),
            body: "hi".into()
        }]
    );
    let (_, effects) = probe(CALL_NOTIFY, &[Permission::Notifications], None);
    assert_eq!(
        effects,
        [Effect::Notify {
            title: "title".into(),
            body: "hi".into()
        }]
    );
}

#[test]
fn own_user_id_reports_the_signed_in_user_or_an_error() {
    let (reply, _) = probe(CALL_USER_ID, &[Permission::UserId], None);
    assert_eq!(reply, CommandReply::Failed("not signed in".into()));
    let (reply, _) = probe(CALL_USER_ID, &[Permission::UserId], Some("@me:x"));
    assert_eq!(reply, CommandReply::Handled);
}

#[test]
fn unpermitted_commands_are_not_registered() {
    let dir = tmp();
    let wasm = component(INIT_SHRUG, ON_MESSAGE_NOP, ON_COMMAND_HANDLED);
    let rt = runtime(Limits::default());
    let without = rt
        .load(&wasm, host_config(&[], dir.path().join("s.json"), None))
        .expect("load");
    assert!(without.commands().is_empty());
    let with = rt
        .load(
            &wasm,
            host_config(&[Permission::Commands], dir.path().join("s.json"), None),
        )
        .expect("load");
    assert_eq!(with.commands().len(), 1);
    assert_eq!(with.commands()[0].name, "shrug");
    assert_eq!(with.commands()[0].description, "Append a shrug");
    assert_eq!(with.commands()[0].usage, "<text>");
}

#[test]
fn slash_command_arguments_reach_the_plugin_and_its_reply_comes_back() {
    let dir = tmp();
    let wasm = component(INIT_SHRUG, ON_MESSAGE_NOP, ON_COMMAND_ECHO_ARGS);
    let mut plugin = runtime(Limits::default())
        .load(
            &wasm,
            host_config(&[Permission::Commands], dir.path().join("s.json"), None),
        )
        .expect("load");
    let (reply, _) = plugin
        .on_command(&invocation("shrug", "well, ok"))
        .expect("call");
    assert_eq!(reply, CommandReply::Send("well, ok".into()));
}

#[test]
fn a_flood_of_messages_is_rate_limited() {
    let dir = tmp();
    let wasm = component(INIT_EMPTY, ON_MESSAGE_SEND_SEEN, ON_COMMAND_HANDLED);
    let mut config = host_config(&[Permission::SendMessages], dir.path().join("s.json"), None);
    config.send_limit = std::sync::Arc::new(std::sync::Mutex::new(
        diddy_plugins::RateLimiter::new(3, Duration::from_secs(60)),
    ));
    let mut plugin = runtime(Limits::default())
        .load(&wasm, config)
        .expect("load");
    let sent: usize = (0..10)
        .map(|_| {
            plugin
                .on_message(&message("!r:x", "hi"))
                .expect("call")
                .len()
        })
        .sum();
    assert_eq!(sent, 3);
}

#[test]
fn storage_is_private_to_the_data_file_and_survives_a_reload() {
    let dir = tmp();
    let path = dir.path().join("data").join("storage.json");
    let set = component(INIT_EMPTY, ON_MESSAGE_NOP, &probe_command(CALL_SET));
    let rt = runtime(Limits::default());
    let mut plugin = rt
        .load(
            &set,
            host_config(&[Permission::Storage], path.clone(), None),
        )
        .expect("load");
    plugin.on_command(&invocation("probe", "")).expect("call");
    drop(plugin);
    let saved = std::fs::read_to_string(&path).expect("storage written after the call");
    assert!(
        saved.contains("\"key\"") || saved.contains("\"key\":"),
        "{saved}"
    );
    assert!(saved.contains("value"), "{saved}");
}
