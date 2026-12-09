//! The example plugin, end to end. It needs the wasm toolchain, so the test
//! only runs when `examples/plugins/hello/build.sh` has been run.

use std::path::Path;

use diddy_plugins::manager::{CommandOutcome, PluginManager, PluginStatus};
use diddy_plugins::{Effect, Limits, MessageEvent};

#[test]
fn the_example_plugin_loads_and_works() {
    let built = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/plugins/hello/dist");
    if !built.join("hello.wasm").is_file() {
        eprintln!("skipped: run examples/plugins/hello/build.sh first");
        return;
    }
    let tmp = tempfile::tempdir().expect("tempdir");
    let manager = PluginManager::new(tmp.path(), Limits::default()).expect("manager");
    let candidate = manager.inspect(&built).expect("inspect");
    manager.install(&candidate).expect("install");
    assert_eq!(manager.summaries()[0].status, PluginStatus::Enabled);
    assert!(manager.has_command("shrug"));
    assert!(manager.has_command("hello"));

    assert_eq!(
        manager.run_command("!r:x", "shrug", "oh well"),
        CommandOutcome::Send {
            // Markdown for `oh well ¯\_(ツ)_/¯`.
            body: r"oh well ¯\\\_(ツ)_/¯".into(),
            actions: Vec::new()
        }
    );

    let message = MessageEvent {
        room_id: "!r:x".into(),
        event_id: Some("$1".into()),
        sender: "@a:x".into(),
        sender_name: "A".into(),
        kind: "text".into(),
        body: "hi".into(),
        timestamp_ms: 1,
        is_own: false,
    };
    assert!(manager.dispatch_message(&message).is_empty());
    assert!(manager.dispatch_message(&message).is_empty());

    let CommandOutcome::Handled { actions } = manager.run_command("!r:x", "hello", "") else {
        panic!("/hello should be handled");
    };
    assert_eq!(
        actions[0].effect,
        Effect::Notify {
            title: "Hello from a plugin".into(),
            body: "I have seen 2 messages.".into()
        }
    );
}
