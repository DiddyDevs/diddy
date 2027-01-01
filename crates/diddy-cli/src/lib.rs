//! Diddy without its window: every command from a terminal, for agents (`diddy mcp`) and over HTTP
//! (`diddy serve`).
//!
//! A command is defined once, in [`command`]. The front ends ([`cli`], [`mcp`], [`http`]) turn what
//! they are given into its input and send it over [`link`] to the process that has the profile
//! ([`host`]): the desktop app if it runs, else a process without a window that is started for it.

mod agents;
mod arguments;
pub mod cli;
pub mod command;
mod commands;
pub mod events;
pub mod failure;
mod gateway;
pub mod host;
mod http;
pub mod instance;
pub mod link;
mod login;
mod mcp;
mod output;
pub mod terminal;
mod webhook;
pub mod wire;

use serde_json::{Value, json};

/// Resolves when the process is asked to end.
pub(crate) async fn terminate() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let Ok(mut term) = signal(SignalKind::terminate()) else {
            let _ = tokio::signal::ctrl_c().await;
            return;
        };
        tokio::select! {
            _ = term.recv() => {}
            _ = tokio::signal::ctrl_c() => {}
        }
    }
    #[cfg(not(unix))]
    let _ = tokio::signal::ctrl_c().await;
}

/// A command as programs are told of it.
pub(crate) fn describe(command: &command::Command) -> Value {
    json!({
        "command": command.name,
        "about": command.about,
        "permission": command.permission,
        "needs_desktop": command.place == command::Place::Desktop,
        "input": command.schema,
    })
}
