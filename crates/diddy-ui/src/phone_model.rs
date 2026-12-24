//! The layout of narrow windows, as on a phone: one column at a time instead of the space rail,
//! the room list and the room side by side. Which column shows needs no state of its own: it is
//! the room or page if one is open, else the lists. Going back closes what is open.

use std::time::Duration;

use gpui::{Pixels, px};

pub mod bounce;
pub mod flick;
pub mod glide;
pub mod nav;
pub mod pull;

/// The narrowest window with the columns side by side.
const COLUMNS_FROM: f32 = 700.;

pub fn is_phone(width: f32) -> bool {
    width < COLUMNS_FROM
}

/// A drawer (threads, members, the chat of a call) covers the room on a phone.
pub fn drawer_width(window: f32, beside_room: Pixels) -> Pixels {
    if is_phone(window) {
        px(window)
    } else {
        beside_room
    }
}

/// The smallest thing a finger hits reliably, by Apple's Human Interface Guidelines.
pub const TOUCH_TARGET: f32 = 44.;

/// The text size in percent. A message is 15 px at 100 %, and body text on a phone is 17.
pub fn text_scale(setting: u16, phone: bool) -> u16 {
    if phone {
        (f32::from(setting) * 17. / 15.).round() as u16
    } else {
        setting
    }
}

/// How long a room takes to slide in or out.
pub const SLIDE: Duration = Duration::from_millis(350);

/// How far the lists have moved aside while a room covers them, as a share of the width.
const PARALLAX: f32 = 0.3;

/// Where the room's left edge and that of the lists under it are, as shares of the width.
/// `open` is 1 with the room in place and 0 once it has left to the right.
pub fn slide(open: f32) -> (f32, f32) {
    let open = open.clamp(0., 1.);
    (1. - open, -PARALLAX * open)
}

/// What is open over the lists.
#[derive(Clone, Copy, Debug, Default)]
pub struct Open {
    pub viewer: bool,
    pub profile: bool,
    pub thread: bool,
    pub members: bool,
    pub call_chat: bool,
    /// A room or page.
    pub content: bool,
}

/// What going back closes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Back {
    Viewer,
    Profile,
    Thread,
    Members,
    CallChat,
    Content,
}

/// Going back closes one thing, the topmost. `None` with only the lists on screen.
pub fn back(open: Open) -> Option<Back> {
    [
        (open.viewer, Back::Viewer),
        (open.profile, Back::Profile),
        (open.members, Back::Members),
        (open.thread, Back::Thread),
        (open.call_chat, Back::CallChat),
        (open.content, Back::Content),
    ]
    .into_iter()
    .find_map(|(open, step)| open.then_some(step))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phones_get_one_column_and_small_windows_keep_theirs() {
        for phone in [320., 390., 440., 699.] {
            assert!(is_phone(phone), "{phone}");
        }
        // An iPhone on its side, an iPad, the smallest window with columns so far.
        for columns in [700., 744., 800., 1200.] {
            assert!(!is_phone(columns), "{columns}");
        }
    }

    #[test]
    fn a_message_has_the_size_of_body_text_on_a_phone() {
        assert_eq!(text_scale(100, false), 100);
        assert_eq!((15. * f32::from(text_scale(100, true)) / 100.).round(), 17.);
        assert!(text_scale(125, true) > text_scale(100, true));
    }

    #[test]
    fn a_room_slides_over_the_lists_and_both_end_in_place() {
        assert_eq!(slide(0.), (1., 0.));
        assert_eq!(slide(1.), (0., -PARALLAX));
        assert_eq!(slide(0.5), (0.5, -PARALLAX / 2.));
        // A spring or a finger can go too far.
        assert_eq!(slide(1.2), slide(1.));
        assert_eq!(slide(-0.1), slide(0.));
    }

    #[test]
    fn a_drawer_fills_a_phone_and_keeps_its_width_beside_a_room() {
        assert_eq!(drawer_width(390., px(280.)), px(390.));
        assert_eq!(drawer_width(1200., px(280.)), px(280.));
    }

    #[test]
    fn going_back_closes_one_thing_after_the_other_from_the_top() {
        let mut open = Open {
            viewer: true,
            profile: true,
            thread: true,
            members: true,
            call_chat: true,
            content: true,
        };
        let mut closed = Vec::new();
        while let Some(step) = back(open) {
            closed.push(step);
            match step {
                Back::Viewer => open.viewer = false,
                Back::Profile => open.profile = false,
                Back::Thread => open.thread = false,
                Back::Members => open.members = false,
                Back::CallChat => open.call_chat = false,
                Back::Content => open.content = false,
            }
        }
        use Back::*;
        assert_eq!(
            closed,
            [Viewer, Profile, Members, Thread, CallChat, Content]
        );
    }
}
