//! The rules of the in-app notification toasts, as the previous client's
//! `toastLogic.ts`: the stack keeps the newest toast in front, a toast for
//! the same key (a room, or the invitations) is updated in place and moves to
//! the front instead of piling up, and the ones behind peek out below.

use std::time::Duration;

/// Most toasts on screen at once.
pub const TOAST_MAX: usize = 3;
/// How long a short toast stays while the pointer is not on the stack.
pub const TOAST_DURATION: Duration = Duration::from_secs(5);
/// The longest a toast stays, however long its text.
pub const TOAST_MAX_DURATION: Duration = Duration::from_secs(12);
/// Width of a toast card.
pub const TOAST_WIDTH: f32 = 360.;
/// Room for the title and two lines of text.
pub const TOAST_HEIGHT: f32 = 80.;
/// Lines of the text before it is cut with an ellipsis.
pub const TOAST_BODY_LINES: usize = 2;
pub const TOAST_GAP: f32 = 8.;
/// How far each toast behind the front one peeks out below it.
pub const TOAST_PEEK: f32 = 8.;
const TOAST_SCALE_STEP: f32 = 0.05;
/// The key of the toast about new invitations.
pub const INVITES_KEY: &str = "invites";
/// The key of the toast that tells Diddy joined a Diddy room by itself.
pub const DIDDY_ROOM_KEY: &str = "diddy-room";

/// Title and body of the toast about the Diddy room that was joined in the
/// background; `space_name` is empty for a space without a name.
pub fn diddy_room_joined(space_name: &str) -> (String, String) {
    let space_name = space_name.trim();
    let body = if space_name.is_empty() {
        "Diddy joined the Diddy room of a space you are in, to show profiles and name styles. \
         Leave it any time and Diddy will not join it again."
            .to_owned()
    } else {
        format!(
            "Diddy joined the Diddy room of {space_name}, to show profiles and name styles. \
             Leave it any time and Diddy will not join it again."
        )
    };
    ("Joined the Diddy room".to_owned(), body)
}

/// How long a toast with this text stays: two seconds plus the time to read
/// it at about 15 characters a second, from [`TOAST_DURATION`] to
/// [`TOAST_MAX_DURATION`].
pub fn toast_duration(title: &str, body: &str) -> Duration {
    let chars = (title.chars().count() + body.chars().count()) as u64;
    Duration::from_millis(2_000 + chars * 1_000 / 15).clamp(TOAST_DURATION, TOAST_MAX_DURATION)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Toast {
    /// One toast per key: the room ID, or [`INVITES_KEY`].
    pub key: String,
    /// The room a click opens; `None` for the invitations.
    pub room_id: Option<String>,
    pub title: String,
    pub body: String,
    /// A mention: the avatar gets the accent ring.
    pub highlight: bool,
    /// Changes with every update, so a toast that was shown again restarts
    /// its timer and an old timer does not close the new toast.
    pub stamp: u64,
}

/// `toast` in front of the others; one with the same key is replaced. At
/// most [`TOAST_MAX`] stay.
pub fn upsert(list: &[Toast], toast: Toast) -> Vec<Toast> {
    std::iter::once(toast.clone())
        .chain(list.iter().filter(|other| other.key != toast.key).cloned())
        .take(TOAST_MAX)
        .collect()
}

pub fn remove(list: &[Toast], key: &str) -> Vec<Toast> {
    list.iter()
        .filter(|toast| toast.key != key)
        .cloned()
        .collect()
}

/// Whether a timer that was set for `key` at `stamp` still closes something.
pub fn is_current(list: &[Toast], key: &str, stamp: u64) -> bool {
    list.iter()
        .any(|toast| toast.key == key && toast.stamp == stamp)
}

/// Where the toast at `index` (0 is the front) sits below the top of the
/// stack, how wide it is as a share of [`TOAST_WIDTH`] and how opaque.
/// Collapsed, the ones behind shrink and peek out; expanded (pointer on the
/// stack), they line up with a gap.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placement {
    pub y: f32,
    pub scale: f32,
    pub opacity: f32,
}

pub fn placement(index: usize, expanded: bool) -> Placement {
    let index_f = index as f32;
    if expanded {
        Placement {
            y: index_f * (TOAST_HEIGHT + TOAST_GAP),
            scale: 1.,
            opacity: 1.,
        }
    } else {
        Placement {
            y: index_f * TOAST_PEEK,
            scale: (1. - index_f * TOAST_SCALE_STEP).max(0.5),
            opacity: if index < TOAST_MAX { 1. } else { 0. },
        }
    }
}

/// Height of the stack of `count` toasts.
pub fn stack_height(count: usize, expanded: bool) -> f32 {
    match count {
        0 => 0.,
        n if expanded => n as f32 * (TOAST_HEIGHT + TOAST_GAP) - TOAST_GAP,
        n => TOAST_HEIGHT + (n - 1) as f32 * TOAST_PEEK,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn toast(key: &str, stamp: u64) -> Toast {
        Toast {
            key: key.into(),
            room_id: Some(key.into()),
            title: key.into(),
            body: "hi".into(),
            highlight: false,
            stamp,
        }
    }

    fn keys(list: &[Toast]) -> Vec<&str> {
        list.iter().map(|t| t.key.as_str()).collect()
    }

    #[test]
    fn the_joined_diddy_room_toast_names_the_space_when_it_has_a_name() {
        let (title, body) = diddy_room_joined(" Friends ");
        assert_eq!(title, "Joined the Diddy room");
        assert!(body.starts_with("Diddy joined the Diddy room of Friends, to show"));
        assert!(diddy_room_joined("").1.contains("of a space you are in"));
        assert!(diddy_room_joined("  ").1.contains("of a space you are in"));
    }

    #[test]
    fn the_newest_toast_is_in_front_and_three_stay() {
        let mut list = Vec::new();
        for (stamp, key) in ["a", "b", "c", "d"].into_iter().enumerate() {
            list = upsert(&list, toast(key, stamp as u64));
        }
        assert_eq!(keys(&list), ["d", "c", "b"]);
    }

    #[test]
    fn a_toast_of_the_same_room_is_updated_and_moves_to_the_front() {
        let list = upsert(&upsert(&[], toast("a", 1)), toast("b", 2));
        let list = upsert(
            &list,
            Toast {
                body: "newer".into(),
                ..toast("a", 3)
            },
        );
        assert_eq!(keys(&list), ["a", "b"]);
        assert_eq!(list[0].body, "newer");
        assert_eq!(list[0].stamp, 3);
    }

    #[test]
    fn removing_and_stale_timers() {
        let list = upsert(&upsert(&[], toast("a", 1)), toast("b", 2));
        assert_eq!(keys(&remove(&list, "a")), ["b"]);
        assert_eq!(remove(&list, "x"), list);
        assert!(is_current(&list, "a", 1));
        // The room got a new message since the timer was set.
        let list = upsert(&list, toast("a", 5));
        assert!(!is_current(&list, "a", 1));
        assert!(is_current(&list, "a", 5));
        assert!(!is_current(&remove(&list, "a"), "a", 5));
    }

    #[test]
    fn behind_the_front_toast_the_others_peek_out_and_shrink() {
        assert_eq!(
            placement(0, false),
            Placement {
                y: 0.,
                scale: 1.,
                opacity: 1.
            }
        );
        let second = placement(1, false);
        assert_eq!((second.y, second.opacity), (8., 1.));
        assert!((second.scale - 0.95).abs() < 1e-6);
        assert_eq!(placement(3, false).opacity, 0.);
        assert_eq!(placement(30, false).scale, 0.5);
    }

    #[test]
    fn hovering_fans_the_stack_out() {
        assert_eq!(placement(2, true).y, 176.);
        assert_eq!(placement(2, true).scale, 1.);
        assert_eq!(stack_height(0, false), 0.);
        assert_eq!(stack_height(1, false), 80.);
        assert_eq!(stack_height(3, false), 96.);
        assert_eq!(stack_height(3, true), 3. * 88. - 8.);
    }

    #[test]
    fn longer_toasts_stay_longer_up_to_a_limit() {
        assert_eq!(toast_duration("Alice", "hi"), TOAST_DURATION);
        let (title, body) = diddy_room_joined("Friends");
        let long = toast_duration(&title, &body);
        assert!(
            long > TOAST_DURATION && long < TOAST_MAX_DURATION,
            "{long:?}"
        );
        assert_eq!(toast_duration("", &"x".repeat(1_000)), TOAST_MAX_DURATION);
        // Characters, not bytes.
        assert_eq!(
            toast_duration("", &"ä".repeat(60)),
            toast_duration("", &"a".repeat(60))
        );
    }
}
