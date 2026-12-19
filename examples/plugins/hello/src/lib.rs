//! Example Diddy plugin.
//!
//! * `/shrug [text]` sends `text ¯\_(ツ)_/¯`.
//! * `/hello` shows a notification with the number of messages seen so far.
//! * Every message in an open room increments a counter kept in plugin storage.

wit_bindgen::generate!({
    path: "../../../crates/diddy-plugins/wit",
    world: "plugin",
});

// The world's own types (`CommandSpec`, `MessageEvent`, …) are already in scope:
// `generate!` defines them here because the world `use`s them.
use diddy::plugin::host::{self, LogLevel};

const COUNTER_KEY: &str = "messages-seen";
/// Diddy sends what a plugin returns as Markdown, where a backslash escapes the
/// next character: this reads `¯\_(ツ)_/¯` once rendered.
const SHRUG: &str = r"¯\\\_(ツ)_/¯";

struct Hello;

impl Guest for Hello {
    fn init() -> Vec<CommandSpec> {
        host::log(LogLevel::Info, "hello plugin loaded");
        vec![
            CommandSpec {
                name: "shrug".into(),
                description: "Append a shrug to your message".into(),
                usage: "[text]".into(),
            },
            CommandSpec {
                name: "hello".into(),
                description: "Say hello and count the messages seen".into(),
                usage: String::new(),
            },
        ]
    }

    fn on_message(_message: MessageEvent) {
        let seen = counter().saturating_add(1);
        // Without the `storage` permission this fails; a counter is not worth a crash.
        let _ = host::storage_set(COUNTER_KEY, &seen.to_string());
    }

    fn on_command(invocation: CommandInvocation) -> CommandResult {
        match invocation.name.as_str() {
            "shrug" => {
                let text = invocation.args.trim();
                CommandResult::Send(if text.is_empty() {
                    SHRUG.to_owned()
                } else {
                    format!("{text} {SHRUG}")
                })
            }
            "hello" => {
                let body = format!("I have seen {} messages.", counter());
                match host::notify("Hello from a plugin", &body) {
                    Ok(()) => CommandResult::Handled,
                    Err(err) => CommandResult::Failed(err),
                }
            }
            other => CommandResult::Failed(format!("unknown command /{other}")),
        }
    }

    /// Calls, the network and the video player need permissions this plugin does not ask
    /// for, so no event reaches it.
    fn on_event(_event: PluginEvent) -> Result<(), String> {
        Ok(())
    }
}

fn counter() -> u64 {
    host::storage_get(COUNTER_KEY)
        .ok()
        .flatten()
        .and_then(|value| value.parse().ok())
        .unwrap_or(0)
}

export!(Hello);
