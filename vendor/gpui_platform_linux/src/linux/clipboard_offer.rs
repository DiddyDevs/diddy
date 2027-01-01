//! Diddy patch: pictures on the clipboard. What a copy offers to other programs, and how its bytes
//! are split into requests. No GPUI in here, so that `crates/diddy/tests/clipboard_offer.rs` can
//! include it.

use std::ops::Range;

/// Text mime types that we'll offer to other programs.
pub(crate) const TEXT_MIME_TYPES: [&str; 3] =
    ["text/plain;charset=utf-8", "UTF8_STRING", "text/plain"];

/// The types a Wayland copy is offered as: those of text, the picture's own type, or both.
pub(crate) fn offers(text: bool, picture: Option<&'static str>) -> Vec<&'static str> {
    let text = text.then_some(TEXT_MIME_TYPES).into_iter().flatten();
    text.chain(picture).collect()
}

/// `len` bytes in pieces of at most `most`, in order. Nothing at all is one empty piece, as the
/// program that asked is to get an answer.
pub(crate) fn chunks(len: usize, most: usize) -> impl Iterator<Item = Range<usize>> {
    let most = most.max(1);
    (0..len.div_ceil(most).max(1)).map(move |piece| {
        let start = piece * most;
        start..len.min(start.saturating_add(most))
    })
}
