//! Matrix logic without any UI dependency.
//!
//! The UI talks to [`Core`] through commands (futures) and receives
//! [`CoreEvent`]s, which carry plain data instead of matrix-sdk types.

pub mod events;
pub mod paths;
mod service;
mod session;

pub use events::{CoreEvent, RoomSummary, SessionState, SyncState};
pub use paths::AppPaths;
pub use service::{Core, LoginRequest};

/// Shown in the user's device list on the homeserver.
pub const DEVICE_DISPLAY_NAME: &str = "Diddy Desktop";
