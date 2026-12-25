//! The layout of narrow windows, as on a phone: one column at a time instead of the space rail,
//! the room list and the room side by side. Which column shows needs no state of its own: it is
//! the room or page if one is open, else the lists. Going back closes what is open.

use gpui::{Pixels, px};

pub mod bounce;
pub mod flick;
pub mod glide;
pub mod nav;
pub mod pan;
pub mod pull;
pub mod swipe;
pub mod tap;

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

/// How much larger text is on a phone: a message is 15 px at 100 %, and there 16, a "callout".
pub const PHONE_TEXT: f32 = 16. / 15.;

/// The text size in percent.
pub fn text_scale(setting: u16, phone: bool) -> u16 {
    if phone {
        (f32::from(setting) * PHONE_TEXT).round() as u16
    } else {
        setting
    }
}

/// How far a screen has moved aside while another covers it, as a share of the width.
const PARALLAX: f32 = 0.25;

/// Where the left edges of the topmost screen and of what is under it are, as shares of the width.
/// `open` is 1 with the topmost in place and 0 once it has left to the right.
pub fn slide(open: f32) -> (f32, f32) {
    let open = open.clamp(0., 1.);
    (1. - open, -PARALLAX * open)
}

/// What is open over the lists.
#[derive(Clone, Copy, Debug, Default)]
pub struct Open {
    pub search: bool,
    pub viewer: bool,
    pub profile: bool,
    pub threads: bool,
    pub thread: bool,
    pub members: bool,
    /// The call screen. It lies over whatever it was opened from.
    pub call: bool,
    pub page: bool,
    pub room: bool,
}

/// A screen that covers what was before it and slides aside again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Screen {
    Room,
    /// A page such as a search or the notifications. It can also lie over a room.
    Page,
    /// The list of a room's threads.
    Threads,
    Thread,
    Members,
    Call,
}

/// The screens over the lists, the topmost last.
pub fn screens(open: Open) -> Vec<Screen> {
    [
        (open.room, Screen::Room),
        (open.page, Screen::Page),
        // The parts of a room are under the page, so they do not show.
        (open.threads && !open.page, Screen::Threads),
        (open.thread && !open.page, Screen::Thread),
        (open.members, Screen::Members),
        (open.call, Screen::Call),
    ]
    .into_iter()
    .filter_map(|(open, screen)| open.then_some(screen))
    .collect()
}

/// What going back closes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Back {
    Search,
    Viewer,
    Profile,
    Screen(Screen),
}

/// Going back closes one thing, the topmost. `None` with only the lists on screen.
pub fn back(open: Open) -> Option<Back> {
    if open.search {
        Some(Back::Search)
    } else if open.viewer {
        Some(Back::Viewer)
    } else if open.profile {
        Some(Back::Profile)
    } else {
        screens(open).last().copied().map(Back::Screen)
    }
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
    fn a_message_is_a_little_larger_on_a_phone() {
        assert_eq!(text_scale(100, false), 100);
        assert_eq!((15. * f32::from(text_scale(100, true)) / 100.).round(), 16.);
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
            search: true,
            viewer: true,
            profile: true,
            threads: true,
            thread: true,
            members: true,
            call: true,
            page: false,
            room: true,
        };
        let mut closed = Vec::new();
        while let Some(step) = back(open) {
            closed.push(step);
            match step {
                Back::Search => open.search = false,
                Back::Viewer => open.viewer = false,
                Back::Profile => open.profile = false,
                Back::Screen(Screen::Threads) => open.threads = false,
                Back::Screen(Screen::Thread) => open.thread = false,
                Back::Screen(Screen::Members) => open.members = false,
                Back::Screen(Screen::Call) => open.call = false,
                Back::Screen(Screen::Page) => open.page = false,
                Back::Screen(Screen::Room) => open.room = false,
            }
        }
        use Screen::*;
        assert_eq!(
            closed,
            [
                Back::Search,
                Back::Viewer,
                Back::Profile,
                Back::Screen(Call),
                Back::Screen(Members),
                Back::Screen(Thread),
                Back::Screen(Threads),
                Back::Screen(Room)
            ]
        );
    }

    #[test]
    fn a_page_hides_the_parts_of_the_room_under_it_but_not_its_own_members() {
        let open = Open {
            room: true,
            page: true,
            thread: true,
            members: true,
            ..Open::default()
        };
        assert_eq!(screens(open), [Screen::Room, Screen::Page, Screen::Members]);
        assert!(screens(Open::default()).is_empty());
    }

    #[test]
    fn a_call_lies_over_what_it_was_opened_from_and_leaves_it_as_it_was() {
        let chat = Open {
            room: true,
            ..Open::default()
        };
        let call = Open { call: true, ..chat };
        assert_eq!(screens(call), [Screen::Room, Screen::Call]);
        assert_eq!(back(call), Some(Back::Screen(Screen::Call)));
        assert_eq!(screens(chat), [Screen::Room]);
        // From the bar over the lists.
        let lists = Open {
            call: true,
            ..Open::default()
        };
        assert_eq!(screens(lists), [Screen::Call]);
    }
}
