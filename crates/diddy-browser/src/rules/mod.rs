//! Wording, ordering and clamping as pure functions, and the app's state as a
//! machine: everything here builds on every platform and is tested natively.
//! The browser-only code around it stays thin, as there is no test homeserver
//! in CI.

pub mod flow;
pub mod homeserver;
pub mod keys;
pub mod login;
pub mod recovery;
pub mod retry;
pub mod rooms;
pub mod session;
pub mod text;
pub mod time;
pub mod timeline;
