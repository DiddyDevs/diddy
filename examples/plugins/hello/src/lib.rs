//! Example Diddy plugin.
//!
//! * `/shrug [text]` sends `text ¯\_(ツ)_/¯`.
//! * `/hello` shows a notification with the number of messages seen so far.
//! * Every message in an open room increments a counter kept in plugin storage.

wit_bindgen::generate!({
    path: "../../../crates/diddy-plugins/wit",
    world: "plugin",
});

use diddy::plugin::host::{self, LogLevel};
use diddy::plugin::types::{CommandInvocation, CommandResult, CommandSpec, MessageEvent};

const COUNTER_KEY: &str = "messages-seen";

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
                let shrug = r"¯\_(ツ)_/¯";
                CommandResult::Send(if text.is_empty() {
                    shrug.to_owned()
                } else {
                    format!("{text} {shrug}")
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
}

fn counter() -> u64 {
    host::storage_get(COUNTER_KEY)
        .ok()
        .flatten()
        .and_then(|value| value.parse().ok())
        .unwrap_or(0)
}

export!(Hello);
