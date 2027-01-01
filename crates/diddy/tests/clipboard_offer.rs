//! What a copy offers to other programs and in what pieces it is sent: rules that
//! `vendor/gpui_platform_linux` adds to GPUI's clipboard. That crate is not part of the workspace,
//! so its own tests do not run.
#![cfg(target_os = "linux")]

#[path = "../../../vendor/gpui_platform_linux/src/linux/clipboard_offer.rs"]
mod rules;

use rules::{TEXT_MIME_TYPES, chunks, offers};

#[test]
fn a_copy_is_offered_as_what_it_is() {
    assert_eq!(offers(true, None), TEXT_MIME_TYPES);
    assert_eq!(offers(false, Some("image/png")), ["image/png"]);
    let both = offers(true, Some("image/png"));
    assert_eq!(both.len(), TEXT_MIME_TYPES.len() + 1);
    assert_eq!(both[..TEXT_MIME_TYPES.len()], TEXT_MIME_TYPES);
    assert_eq!(both.last(), Some(&"image/png"));
    assert!(offers(false, None).is_empty());
}

#[test]
fn bytes_go_in_pieces_that_leave_nothing_out() {
    let pieces = |len, most| {
        chunks(len, most)
            .map(|piece| (piece.start, piece.end))
            .collect::<Vec<_>>()
    };
    assert_eq!(pieces(3, 4), [(0, 3)]);
    assert_eq!(pieces(8, 4), [(0, 4), (4, 8)]);
    assert_eq!(pieces(9, 4), [(0, 4), (4, 8), (8, 9)]);
    // Whoever asked is answered, also when there is nothing.
    assert_eq!(pieces(0, 4), [(0, 0)]);
}
