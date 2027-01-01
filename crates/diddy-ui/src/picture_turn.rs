//! The turns in which the pictures of messages are downloaded, so that those on screen do not
//! wait for all that were scrolled past.
//!
//! The core downloads a few whole files at a time, first come, first served. A picture waits here
//! instead, where whoever asked last goes first ([`Turns`]), and is asked for only if something
//! still shows it once it is its turn.

use std::cell::RefCell;

use async_channel::{Sender, bounded};
use diddy_core::{FetchFormat, MediaSourceRef};

use crate::avatar_film_model::Turns;

#[cfg(test)]
mod spec;

/// Pictures downloaded at a time: fewer than the 16 whole files the core downloads at a time, so
/// that some places stay free for the viewer, PDFs and texts, which do not wait here.
const AT_ONCE: usize = 12;

/// Whether a picture waits for a turn: one that the core downloads as a whole file. It does not
/// queue a server's thumbnail.
pub fn needs_turn(source: &MediaSourceRef, format: FetchFormat) -> bool {
    // There is no thumbnail of an encrypted file: whatever was asked for, the file comes.
    source.is_encrypted() || matches!(format, FetchFormat::File)
}

/// Whether a picture is still downloaded, or decoded, when it gets there.
pub fn still_wanted(scrolled_past: bool) -> bool {
    !scrolled_past
}

/// Ends a turn and calls the next in line. `call` says whether that one is still there: one that
/// is gone is passed over, or its place would be lost for good.
fn pass_on<T>(turns: &mut Turns<T>, mut call: impl FnMut(T) -> bool) {
    while let Some(next) = turns.leave() {
        if call(next) {
            return;
        }
    }
}

thread_local! {
    static TURNS: RefCell<Turns<Sender<()>>> = RefCell::new(Turns::new(AT_ONCE));
}

/// The right to download a picture, until it is dropped.
pub struct Turn;

impl Turn {
    pub async fn wait() -> Self {
        let (ticket, called) = bounded(1);
        if TURNS.with_borrow_mut(|turns| turns.come(ticket)).is_none() {
            called.recv().await.ok();
        }
        Self
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        TURNS.with_borrow_mut(|turns| pass_on(turns, |next| next.try_send(()).is_ok()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whole_files_wait_for_a_turn_and_thumbnails_do_not() {
        let plain = MediaSourceRef::Plain("mxc://x/a".into());
        let encrypted = MediaSourceRef::Encrypted {
            url: "mxc://x/b".into(),
            json: "{}".into(),
        };
        let thumbnail = FetchFormat::Thumbnail {
            width: 800,
            height: 600,
        };
        assert!(!needs_turn(&plain, thumbnail));
        assert!(needs_turn(&plain, FetchFormat::File));
        assert!(needs_turn(&encrypted, thumbnail));
        assert!(needs_turn(&encrypted, FetchFormat::File));
    }

    #[test]
    fn a_place_is_not_lost_on_one_that_is_gone() {
        let mut turns = Turns::new(1);
        assert_eq!(turns.come("a"), Some("a"));
        assert_eq!(turns.come("b"), None);
        assert_eq!(turns.come("gone"), None);
        let mut called = Vec::new();
        pass_on(&mut turns, |next| {
            called.push(next);
            next != "gone"
        });
        assert_eq!(called, ["gone", "b"]);
        pass_on(&mut turns, |_| true);
        assert_eq!(turns.come("c"), Some("c"));
    }
}
