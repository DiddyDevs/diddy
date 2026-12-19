//! Sandboxed WebAssembly plugins for Diddy.
//!
//! This crate knows nothing about GPUI or Matrix. The application feeds it
//! plain-data events and performs the [`Effect`]s plugins ask for. The plugin
//! author's reference is `wit/plugin.wit` and the example in
//! `examples/plugins/hello`.

mod api;
mod host;
pub mod manager;
pub mod manifest;
mod runtime;
pub mod storage;
pub mod store;

mod bindings {
    wasmtime::component::bindgen!({
        path: "wit",
        world: "plugin",
        // Calls into a plugin are futures, so that the host can give up on one
        // that is waiting inside WASI (see `runtime.rs`).
        exports: { default: async },
    });
}

pub use api::{
    CallDevice, CallInfo, CallMessage, CommandInvocation, CommandReply, CommandSpec, Effect,
    HttpResponse, MessageEvent, PlayerCommand, PlayerReport, PluginEvent, WatchAction, WatchPrefs,
    WatchToast, WatchVideo, WatchView,
};
pub use host::{HostConfig, RateLimiter};
pub use manifest::{Manifest, ManifestError, Permission};
pub use runtime::{CallError, Limits, LoadedPlugin, Runtime};
pub use store::Builtin;
