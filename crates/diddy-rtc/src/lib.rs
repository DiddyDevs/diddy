//! Calls over MatrixRTC and LiveKit, as rules without I/O.
//!
//! Diddy's own implementation, written from the Matrix proposals and permissively licensed
//! sources; `PROTOCOL.md` has the facts and where each comes from.
//!
//! A [`session::Session`] is one call we are in. It is told what happened ([`port::Input`]) and
//! the time ([`port::Now`]), and answers with what to do ([`port::Output`]). Requests to the
//! homeserver, connections to media servers, timers and random numbers belong to whoever drives
//! it (`diddy-call`), so every order of events can be tried in a spec.
//!
//! | Module | Rules of |
//! |---|---|
//! | [`names`] | event types and field names, today's and the final ones |
//! | [`members`] | who is in the call, in both formats of memberships |
//! | [`hold`] | who stays in the call although their membership lapsed, as they still send |
//! | [`identity`] | which participant of a media server is which member |
//! | [`lifeline`] | our own membership and the delayed leave that outlives a crash |
//! | [`keys`] | when our media key changes, who gets it, whose keys we take |
//! | [`links`] | which media servers to connect to, and with which tokens |
//! | [`ring`] | ringing, declining, and when a call is over |
//! | [`hands`] | raised hands and reactions |
//! | [`media`] | pictures, sound and what we ask to receive of it |

pub mod hands;
pub mod hold;
pub mod identity;
pub mod keys;
pub mod lifeline;
pub mod links;
pub mod media;
pub mod members;
pub mod names;
pub mod port;
pub mod ring;
pub mod session;
pub mod view;
