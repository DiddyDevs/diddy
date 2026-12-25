//! Sandboxed WebAssembly plugins for Diddy.
//!
//! This crate knows nothing about GPUI or Matrix. The application feeds it
//! plain-data events and performs the [`Effect`]s plugins ask for. The plugin
//! author's reference is `wit/plugin.wit` and the example in
//! `examples/plugins/hello`.

mod api;
pub mod call_view;
mod host;
mod life;
pub mod manager;
pub mod manifest;
mod runtime;
pub mod settings;
pub mod storage;
pub mod store;

#[cfg(not(target_family = "wasm"))]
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
    CallDevice, CallInfo, CallMessage, CallPeople, CommandInvocation, CommandReply, CommandSpec,
    Effect, HttpResponse, MessageEvent, PageReport, PluginEvent,
};
pub use host::{Clock, HostConfig, RateLimiter};
pub use manifest::{Manifest, ManifestError, Permission};
pub use runtime::{CallError, Limits, LoadedPlugin, Runtime};
pub use settings::{SettingKind, SettingSpec, SettingValue};
pub use store::Builtin;
