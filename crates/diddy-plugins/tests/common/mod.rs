//! Test plugins written as WebAssembly text.
//!
//! Real plugins are built from Rust (see `examples/plugins/hello`), but tests
//! must not need a wasm toolchain, so they assemble small components by hand:
//! a template that implements the `diddy:plugin/plugin@1.0.0` world (memory,
//! allocator, lowered host imports, lifted exports) around three function
//! bodies the test supplies.
#![allow(dead_code)]

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, Once};
use std::time::Duration;

use diddy_plugins::manager::PluginManager;
use diddy_plugins::{Builtin, CallInfo, HostConfig, Limits, Permission, RateLimiter};
use tempfile::TempDir;

/// A plugin with no commands.
pub const INIT_EMPTY: &str = r#"
(func (export "init") (result i32)
  (i32.store (i32.const 576) (i32.const 0))
  (i32.store (i32.const 580) (i32.const 0))
  (i32.const 576))
"#;

/// Registers `/shrug` (description and usage text included).
pub const INIT_SHRUG: &str = r#"
(data (i32.const 1024) "shrug")
(data (i32.const 1040) "Append a shrug")
(data (i32.const 1060) "<text>")
(func (export "init") (result i32)
  (i32.store (i32.const 600) (i32.const 1024))
  (i32.store (i32.const 604) (i32.const 5))
  (i32.store (i32.const 608) (i32.const 1040))
  (i32.store (i32.const 612) (i32.const 14))
  (i32.store (i32.const 616) (i32.const 1060))
  (i32.store (i32.const 620) (i32.const 6))
  (i32.store (i32.const 576) (i32.const 600))
  (i32.store (i32.const 580) (i32.const 1))
  (i32.const 576))
"#;

pub const ON_MESSAGE_NOP: &str = r#"
(func (export "on-message")
  (param i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i64 i32))
"#;

/// Sends "seen" (written at 1024) to the room of the message.
pub const ON_MESSAGE_SEND_SEEN: &str = r#"
(data (i32.const 1024) "seen")
(func (export "on-message")
  (param i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i64 i32)
  (call $send (i32.const 1024) (i32.const 4) (i32.const 2048)))
"#;

/// Answers every command with `handled`.
pub const ON_COMMAND_HANDLED: &str = r#"
(func (export "on-command") (param i32 i32 i32 i32 i32 i32) (result i32)
  (i32.store8 (i32.const 512) (i32.const 1))
  (i32.const 512))
"#;

/// Answers with `send(args)`: whatever followed the command name.
pub const ON_COMMAND_ECHO_ARGS: &str = r#"
(func (export "on-command") (param i32 i32 i32 i32 i32 i32) (result i32)
  (i32.store8 (i32.const 512) (i32.const 0))
  (i32.store (i32.const 516) (local.get 2))
  (i32.store (i32.const 520) (local.get 3))
  (i32.const 512))
"#;

pub const ON_COMMAND_UNREACHABLE: &str = r#"
(func (export "on-command") (param i32 i32 i32 i32 i32 i32) (result i32)
  unreachable)
"#;

/// A command that calls a host function with `call` (which must leave its
/// `result<_, string>` at 2048) and reports an error as `failed(error)`, success
/// as `handled`.
pub fn probe_command(setup_and_call: &str) -> String {
    format!(
        r#"
(data (i32.const 1024) "hi")
(data (i32.const 1032) "title")
(data (i32.const 1040) "key")
(data (i32.const 1048) "value")
(func (export "on-command") (param i32 i32 i32 i32 i32 i32) (result i32)
  {setup_and_call}
  (if (i32.load8_u (i32.const 2048))
    (then
      (i32.store8 (i32.const 512) (i32.const 2))
      (i32.store (i32.const 516) (i32.load (i32.const 2052)))
      (i32.store (i32.const 520) (i32.load (i32.const 2056))))
    (else (i32.store8 (i32.const 512) (i32.const 1))))
  (i32.const 512))
"#
    )
}

pub const CALL_SEND: &str = "(call $send (i32.const 1024) (i32.const 2) (i32.const 2048))";
pub const CALL_NOTIFY: &str =
    "(call $notify (i32.const 1032) (i32.const 5) (i32.const 1024) (i32.const 2) (i32.const 2048))";
pub const CALL_SET: &str =
    "(call $set (i32.const 1040) (i32.const 3) (i32.const 1048) (i32.const 5) (i32.const 2048))";
pub const CALL_DEL: &str = "(call $del (i32.const 1040) (i32.const 3) (i32.const 2048))";
pub const CALL_USER_ID: &str = "(call $own_user_id (i32.const 2048))";

/// Waits 20 seconds inside a WASI host function, as `thread::sleep` would. No
/// wasm instructions run meanwhile, so neither fuel nor epochs can stop it.
pub const ON_MESSAGE_SLEEP: &str = r#"
(func (export "on-message")
  (param i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i64 i32)
  (call $block (call $subscribe (i64.const 20000000000))))
"#;

/// Builds a component binary from the three exports (plus any data/functions
/// they bring along). Host imports are available as `$log`, `$own_user_id`,
/// `$send`, `$notify`, `$get`, `$set`, `$del`, `$language`, `$display_name`,
/// `$encrypted_devices`, `$send_call` and `$send_encrypted`, WASI timers as
/// `$subscribe` and `$block`; memory is imported.
pub fn component(init: &str, on_message: &str, on_command: &str) -> Vec<u8> {
    let text = format!(
        r#"
(component
  (core module $Libc
    (memory (export "memory") 4)
    (global $heap (mut i32) (i32.const 8192))
    (func (export "realloc") (param i32 i32 i32 i32) (result i32)
      (local $p i32)
      (local.set $p
        (i32.and
          (i32.add (global.get $heap) (i32.sub (local.get 2) (i32.const 1)))
          (i32.xor (i32.sub (local.get 2) (i32.const 1)) (i32.const -1))))
      (global.set $heap (i32.add (local.get $p) (local.get 3)))
      (local.get $p)))
  (core instance $libc (instantiate $Libc))
  (alias core export $libc "memory" (core memory $mem))
  (alias core export $libc "realloc" (core func $realloc))

  (import "diddy:plugin/host@1.0.0" (instance $host
    (type $lv (enum "debug" "info" "warn" "error"))
    (export "log-level" (type $level (eq $lv)))
    (export "log" (func (param "level" $level) (param "message" string)))
    (export "own-user-id" (func (result (result string (error string)))))
    (export "send-message" (func (param "body" string) (result (result (error string)))))
    (export "notify" (func (param "title" string) (param "body" string) (result (result (error string)))))
    (export "storage-get" (func (param "key" string) (result (result (option string) (error string)))))
    (export "storage-set" (func (param "key" string) (param "value" string) (result (result (error string)))))
    (export "storage-delete" (func (param "key" string) (result (result (error string)))))
    (type $d (record (field "user-id" string) (field "device-id" string)))
    (export "call-device" (type $recipient (eq $d)))
    (export "language" (func (result string)))
    (export "display-name" (func (param "user-id" string) (result (result (option string) (error string)))))
    (export "encrypted-devices" (func (result (result (list $recipient) (error string)))))
    (export "send-call-message" (func (param "event-type" string) (param "content" string) (param "to" (list $recipient)) (result (result (error string)))))
    (export "send-encrypted-call-message" (func (param "event-type" string) (param "content" string) (param "to" (list $recipient)) (result (result (error string)))))
  ))
  (alias export $host "log" (func $log_f))
  (alias export $host "own-user-id" (func $own_user_id_f))
  (alias export $host "send-message" (func $send_f))
  (alias export $host "notify" (func $notify_f))
  (alias export $host "storage-get" (func $get_f))
  (alias export $host "storage-set" (func $set_f))
  (alias export $host "storage-delete" (func $del_f))
  (alias export $host "language" (func $language_f))
  (alias export $host "display-name" (func $display_name_f))
  (alias export $host "encrypted-devices" (func $encrypted_devices_f))
  (alias export $host "send-call-message" (func $send_call_f))
  (alias export $host "send-encrypted-call-message" (func $send_encrypted_f))
  (core func $language_c (canon lower (func $language_f) (memory $mem) (realloc $realloc)))
  (core func $display_name_c (canon lower (func $display_name_f) (memory $mem) (realloc $realloc)))
  (core func $encrypted_devices_c (canon lower (func $encrypted_devices_f) (memory $mem) (realloc $realloc)))
  (core func $send_call_c (canon lower (func $send_call_f) (memory $mem) (realloc $realloc)))
  (core func $send_encrypted_c (canon lower (func $send_encrypted_f) (memory $mem) (realloc $realloc)))
  (core func $log_c (canon lower (func $log_f) (memory $mem) (realloc $realloc)))
  (core func $own_user_id_c (canon lower (func $own_user_id_f) (memory $mem) (realloc $realloc)))
  (core func $send_c (canon lower (func $send_f) (memory $mem) (realloc $realloc)))
  (core func $notify_c (canon lower (func $notify_f) (memory $mem) (realloc $realloc)))
  (core func $get_c (canon lower (func $get_f) (memory $mem) (realloc $realloc)))
  (core func $set_c (canon lower (func $set_f) (memory $mem) (realloc $realloc)))
  (core func $del_c (canon lower (func $del_f) (memory $mem) (realloc $realloc)))
  (core instance $host_inst
    (export "log" (func $log_c))
    (export "own-user-id" (func $own_user_id_c))
    (export "send-message" (func $send_c))
    (export "notify" (func $notify_c))
    (export "storage-get" (func $get_c))
    (export "storage-set" (func $set_c))
    (export "storage-delete" (func $del_c))
    (export "language" (func $language_c))
    (export "display-name" (func $display_name_c))
    (export "encrypted-devices" (func $encrypted_devices_c))
    (export "send-call-message" (func $send_call_c))
    (export "send-encrypted-call-message" (func $send_encrypted_c)))

  (import "wasi:io/poll@0.2.0" (instance $poll
    (export "pollable" (type $p (sub resource)))
    (export "[method]pollable.block" (func (param "self" (borrow $p))))))
  (alias export $poll "pollable" (type $pollable))
  (import "wasi:clocks/monotonic-clock@0.2.0" (instance $clock
    (alias outer 1 $pollable (type $outer))
    (export "pollable" (type $p (eq $outer)))
    (export "subscribe-duration" (func (param "when" u64) (result (own $p))))))
  (alias export $poll "[method]pollable.block" (func $block_f))
  (alias export $clock "subscribe-duration" (func $subscribe_f))
  (core func $block_c (canon lower (func $block_f)))
  (core func $subscribe_c (canon lower (func $subscribe_f)))
  (core instance $wasi_inst
    (export "subscribe" (func $subscribe_c))
    (export "block" (func $block_c)))

  (core module $Main
    (import "libc" "memory" (memory 1))
    (import "wasi" "subscribe" (func $subscribe (param i64) (result i32)))
    (import "wasi" "block" (func $block (param i32)))
    (import "host" "log" (func $log (param i32 i32 i32)))
    (import "host" "own-user-id" (func $own_user_id (param i32)))
    (import "host" "send-message" (func $send (param i32 i32 i32)))
    (import "host" "notify" (func $notify (param i32 i32 i32 i32 i32)))
    (import "host" "storage-get" (func $get (param i32 i32 i32)))
    (import "host" "storage-set" (func $set (param i32 i32 i32 i32 i32)))
    (import "host" "storage-delete" (func $del (param i32 i32 i32)))
    (import "host" "language" (func $language (param i32)))
    (import "host" "display-name" (func $display_name (param i32 i32 i32)))
    (import "host" "encrypted-devices" (func $encrypted_devices (param i32)))
    (import "host" "send-call-message" (func $send_call (param i32 i32 i32 i32 i32 i32 i32)))
    (import "host" "send-encrypted-call-message" (func $send_encrypted (param i32 i32 i32 i32 i32 i32 i32)))
    {init}
    {on_message}
    {on_command}
    ;; `on-event` answers every event with `ok`. Its event, a variant, comes
    ;; flattened: the case, then the widest case's slots (the first is an i64
    ;; because of the request id of `http-response`).
    (func (export "on-event") (param i32 i64 i32 i32 i32 i32 i32 i32 i32) (result i32)
      (i32.store8 (i32.const 560) (i32.const 0))
      (i32.const 560))
  )
  (core instance $main (instantiate $Main
    (with "libc" (instance $libc))
    (with "host" (instance $host_inst))
    (with "wasi" (instance $wasi_inst))))
  (alias core export $main "init" (core func $init_c))
  (alias core export $main "on-message" (core func $on_message_c))
  (alias core export $main "on-command" (core func $on_command_c))
  (alias core export $main "on-event" (core func $on_event_c))

  (type $spec0 (record (field "name" string) (field "description" string) (field "usage" string)))
  (type $message0 (record
    (field "room-id" string) (field "event-id" (option string)) (field "sender" string)
    (field "sender-name" string) (field "kind" string) (field "body" string)
    (field "timestamp-ms" u64) (field "is-own" bool)))
  (type $invocation0 (record (field "name" string) (field "args" string) (field "room-id" string)))
  (type $result0 (variant (case "send" string) (case "handled") (case "failed" string)))
  ;; A function can only be exported if the types it mentions are exported too.
  (export $spec "command-spec" (type $spec0))
  (export $message "message-event" (type $message0))
  (export $invocation "command-invocation" (type $invocation0))
  (export $result "command-result" (type $result0))
  (type $device0 (record (field "user-id" string) (field "device-id" string)))
  (export $device "call-device" (type $device0))
  (type $call0 (record (field "room-id" string) (field "own-user-id" string)
    (field "own-device-id" string) (field "devices" (list $device))))
  (export $call "call-info" (type $call0))
  (type $call_message0 (record (field "event-type" string) (field "sender" string)
    (field "content" string)))
  (export $call_message "call-message" (type $call_message0))
  (type $http0 (record (field "status" u16) (field "body" string)))
  (export $http "http-response" (type $http0))
  (type $report0 (variant (case "connected" string) (case "message" string)))
  (export $report "page-report" (type $report0))
  (type $action0 (record (field "id" string) (field "value" (option string))))
  (export $action "ui-action" (type $action0))
  (type $event0 (variant
    (case "call-started" $call) (case "call-devices" (list $device)) (case "call-ended")
    (case "call-message" $call_message) (case "tick")
    (case "http-response" (tuple u64 (result $http (error string))))
    (case "page" $report) (case "settings-changed") (case "ui-action" $action)))
  (export $event "plugin-event" (type $event0))

  (func $init_f (result (list $spec))
    (canon lift (core func $init_c) (memory $mem) (realloc $realloc)))
  (func $on_message_f (param "message" $message)
    (canon lift (core func $on_message_c) (memory $mem) (realloc $realloc)))
  (func $on_command_f (param "invocation" $invocation) (result $result)
    (canon lift (core func $on_command_c) (memory $mem) (realloc $realloc)))
  (export "init" (func $init_f))
  (export "on-message" (func $on_message_f))
  (export "on-command" (func $on_command_f))
  (func $on_event_f (param "event" $event) (result (result (error string)))
    (canon lift (core func $on_event_c) (memory $mem) (realloc $realloc)))
  (export "on-event" (func $on_event_f))
)
"#
    );
    wat::parse_str(&text).unwrap_or_else(|err| panic!("test component does not assemble: {err}"))
}

/// A folder for the manager of a plugin that ships with Diddy. Compiled plugins are kept
/// beside it, for all tests alike: the first test compiles the plugin while the others of its
/// program wait, instead of each compiling it for itself.
pub fn builtin_dir(builtin: &Builtin) -> TempDir {
    static COMPILED: Once = Once::new();
    let dir = || tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).expect("tempdir");
    COMPILED.call_once(|| {
        let dir = dir();
        let manager =
            PluginManager::with_builtins(dir.path(), Limits::default(), vec![builtin.clone()]);
        let started = manager.set_call(Some(CallInfo {
            room_id: "!r:x".into(),
            own_user_id: "@me:x".into(),
            own_device_id: "ME".into(),
            devices: Vec::new(),
        }));
        assert!(started.replies.iter().all(|(_, reply)| reply.is_ok()));
    });
    dir()
}

pub fn host_config(
    permissions: &[Permission],
    storage_path: PathBuf,
    user_id: Option<&str>,
) -> HostConfig {
    HostConfig {
        plugin_id: "test".into(),
        permissions: permissions.iter().copied().collect::<HashSet<_>>(),
        user_id: Arc::new(Mutex::new(user_id.map(str::to_owned))),
        send_limit: Arc::new(Mutex::new(RateLimiter::new(100, Duration::from_secs(10)))),
        notify_limit: Arc::new(Mutex::new(RateLimiter::new(100, Duration::from_secs(10)))),
        storage_path,
        max_effects_per_call: 8,
        call: Arc::new(Mutex::new(None)),
        people: Arc::new(Mutex::new(Default::default())),
        call_events: Vec::new(),
        hosts: Vec::new(),
        call_limit: Arc::new(Mutex::new(RateLimiter::new(100, Duration::from_secs(10)))),
        http_limit: Arc::new(Mutex::new(RateLimiter::new(100, Duration::from_secs(10)))),
        next_request: Arc::new(std::sync::atomic::AtomicU64::new(1)),
        settings: Arc::new(Mutex::new(Vec::new())),
        clock: Default::default(),
    }
}

pub fn message(room: &str, body: &str) -> diddy_plugins::MessageEvent {
    diddy_plugins::MessageEvent {
        room_id: room.into(),
        event_id: Some("$e1".into()),
        sender: "@alice:example.org".into(),
        sender_name: "Alice".into(),
        kind: "text".into(),
        body: body.into(),
        timestamp_ms: 1_700_000_000_000,
        is_own: false,
    }
}
