//! Browser entry point for the same GPUI application as the desktop binary.

#[cfg(target_family = "wasm")]
mod client;
pub mod scripts;
