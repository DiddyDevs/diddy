//! Watch together (#89): everybody in a call watches the same YouTube video, in sync. Play,
//! pause, seek and speed are shared; volume, mute and quality stay with each person.
//!
//! This is the logic of the watch together plugin, which ships with Diddy as a WebAssembly
//! component (`diddy-watch-together-plugin` wraps it in the `diddy:plugin` world). It is pure
//! and has no WIT types, so it is tested like any other crate:
//!
//! * [`protocol`]: the wire format shared with the previous client
//!   (`app.diddy.watch_together` to-device messages, last writer wins);
//! * [`youtube`]: links and the player's messages;
//! * [`page`]: the page with the player and what it is sent;
//! * [`sponsorblock`]: which segments to skip;
//! * [`controller`]: drift, seeks of the user, skips;
//! * [`session`] and [`engine`], which ties them together;
//! * [`view`]: what the call view shows and what pressing it means;
//! * [`plugin`]: the events of the host in, what to ask of it out.
//!
//! Diddy keeps what a sandboxed plugin cannot do: serving the page, drawing the call view the
//! plugin describes, the Matrix messages and the HTTP request.

pub mod controller;
pub mod engine;
pub mod page;
pub mod player;
pub mod plugin;
pub mod prefs;
pub mod protocol;
pub mod session;
pub mod sponsorblock;
pub mod view;
pub mod youtube;

pub use plugin::{Event, Output, Request, WatchPlugin};
pub use prefs::{SettingValue, WatchPrefs};
pub use protocol::{CallDevice, WATCH_EVENT};
