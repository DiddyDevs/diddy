#![cfg(any(target_os = "linux", target_os = "freebsd"))]
mod linux;

pub use linux::{current_platform, linux_platform};
// Diddy patch: the icon of the windows.
#[cfg(feature = "wayland")]
pub use linux::set_toplevel_icon;
