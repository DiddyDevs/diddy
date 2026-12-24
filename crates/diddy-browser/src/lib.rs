//! Diddy in the browser: the client compiled to WebAssembly and drawn into a
//! canvas by GPUI's web backend. See the README.
//!
//! [`rules`] holds everything that decides something; it is built and tested
//! on every platform. The rest is glue to the SDK, GPUI and the page, and
//! exists in the browser only.

pub mod rules;

#[cfg(target_family = "wasm")]
mod app;
#[cfg(target_family = "wasm")]
mod browser;
#[cfg(target_family = "wasm")]
#[allow(dead_code, unused_imports)]
mod components;
#[cfg(target_family = "wasm")]
mod matrix;
#[cfg(target_family = "wasm")]
mod plugin_page;
#[cfg(target_family = "wasm")]
mod push_to_talk;
#[cfg(target_family = "wasm")]
mod spelling;
#[cfg(target_family = "wasm")]
#[allow(dead_code)]
mod theme;

// From the desktop client, with the same names so that the shared components
// find them.
#[cfg(target_family = "wasm")]
#[path = "../../diddy-ui/src/assets.rs"]
#[allow(dead_code)]
mod assets;
#[cfg(target_family = "wasm")]
#[path = "../../diddy-ui/src/icons.rs"]
#[allow(dead_code)]
mod icons;
#[cfg(target_family = "wasm")]
#[path = "../../diddy-ui/src/theme_data.rs"]
#[allow(dead_code)]
mod theme_data;
