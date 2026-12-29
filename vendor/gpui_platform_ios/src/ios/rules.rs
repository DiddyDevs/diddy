//! Diddy patch: the rules of the patches, without anything of UIKit. `crates/diddy-ios` compiles
//! this file into its tests, which run on every system.

use std::ops::Range;

/// How hard the spring of the system's keyboard pulls, per second. Measured frame by frame in a
/// screen recording of an iPhone: it has no overshoot, and its position fits this within a point.
const KEYBOARD_PULL: f32 = 22.;

/// How much of its way the keyboard has done `seconds` after it started, from 0 to 1.
pub fn keyboard_progress(seconds: f32) -> f32 {
    let time = KEYBOARD_PULL * seconds.max(0.);
    let progress = 1. - (1. + time) * (-time).exp();
    // The last point would take as long as all before it.
    if progress > 0.995 { 1. } else { progress }
}

/// How much of the window a keyboard covers: nothing where it floats over it or lies below.
pub fn covered_by_keyboard(window_height: f32, keyboard_top: f32, keyboard_height: f32) -> f32 {
    let bottom = keyboard_top + keyboard_height;
    if keyboard_height <= 0. || bottom < window_height - 1. {
        0.
    } else {
        (window_height - keyboard_top).clamp(0., window_height)
    }
}

/// The window one uses: the one opened last while the user is in the app, none in the background.
pub fn active_window<W>(app_active: bool, open: impl Iterator<Item = W>) -> Option<W> {
    open.last().filter(|_| app_active)
}

/// Whether the display link pauses after drawing: only while the app is active and GPUI asked for
/// another frame. In the background neither draws nor wakes the app.
pub fn pauses_after_frame(active: bool, requested: bool) -> bool {
    !active || !requested
}

/// Whether letting go of a swipe from the edge goes back: thrown that way, or past a third of
/// the width and not thrown back. In shares of the width and points per second.
pub fn goes_back(progress: f64, speed: f64) -> bool {
    const THROWN: f64 = 300.;
    speed > THROWN || (progress > 1. / 3. && speed > -THROWN)
}

/// Whether the app changed more than UIKit asked for, such as a shortcode that became an emoji:
/// then UIKit has to be told, or the ranges it remembers are off. All in UTF-16 units.
pub fn changed_otherwise(
    length_before: usize,
    replaced: Range<usize>,
    inserted: usize,
    length_after: usize,
    cursor_after: Range<usize>,
) -> bool {
    let expected = (length_before + inserted).saturating_sub(replaced.len());
    let cursor = replaced.start + inserted;
    length_after != expected || cursor_after != (cursor..cursor)
}

/// The point a finger on the space bar has taken the cursor to, kept on the text: where the
/// cursor was, moved as far as the finger did.
pub fn floating_cursor(
    start: (f64, f64),
    finger_from: (f64, f64),
    finger: (f64, f64),
    field: (f64, f64, f64, f64),
) -> (f64, f64) {
    let (left, top, width, height) = field;
    // Just inside, as the edges belong to nobody.
    let within =
        |at: f64, from: f64, size: f64| at.clamp(from + 0.5, (from + size - 0.5).max(from + 0.5));
    (
        within(start.0 + finger.0 - finger_from.0, left, width),
        within(start.1 + finger.1 - finger_from.1, top, height),
    )
}

/// The range of the word around `cursor`, for "Select" in the menu over a text: the letters on
/// both sides, or what is next to it. In UTF-16 units, as UIKit counts.
pub fn word_around(text: &str, cursor: usize) -> Option<Range<usize>> {
    let mut at = 0;
    let units: Vec<(usize, char)> = text
        .chars()
        .map(|letter| {
            let start = at;
            at += letter.len_utf16();
            (start, letter)
        })
        .collect();
    let in_word = |letter: char| letter.is_alphanumeric() || letter == '_' || letter == '\'';
    // The letter behind the cursor, or before it at the end of a word.
    let hit = units
        .iter()
        .position(|(start, letter)| *start + letter.len_utf16() > cursor && in_word(*letter))
        .filter(|&hit| units[hit].0 <= cursor)
        .or_else(|| {
            let before = units.iter().rposition(|(start, _)| *start < cursor)?;
            in_word(units[before].1).then_some(before)
        })?;
    let first = units[..hit]
        .iter()
        .rposition(|(_, letter)| !in_word(*letter))
        .map_or(0, |at| at + 1);
    let last = units[hit..]
        .iter()
        .position(|(_, letter)| !in_word(*letter))
        .map_or(units.len(), |after| hit + after);
    let end = units.get(last).map_or(at, |(start, _)| *start);
    Some(units[first].0..end)
}

/// Whether the link goes through the system rather than the app's web view.
/// X's links are universal links: only the system opens them in the X app, while the
/// Safari view stays on X's web page. The previous client followed them through the system.
pub fn x_link_goes_to_system(url: &str) -> bool {
    let Some(authority) = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .and_then(|rest| rest.split(['/', '?', '#']).next())
    else {
        return false;
    };
    let host = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    let host = host.rsplit_once(':').map_or(host, |(host, _)| host);
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    matches!(
        host.as_str(),
        "x.com"
            | "www.x.com"
            | "mobile.x.com"
            | "twitter.com"
            | "www.twitter.com"
            | "mobile.twitter.com"
            | "m.twitter.com"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_keyboard_slides_like_the_one_in_the_recording() {
        // The share it had left, in frames of a sixtieth of a second.
        let recorded = [
            (2., 0.847),
            (4., 0.572),
            (6., 0.345),
            (8., 0.197),
            (10., 0.105),
            (12., 0.052),
            (14., 0.031),
        ];
        for (frame, left) in recorded {
            let progress = keyboard_progress(frame / 60.);
            assert!((1. - progress - left).abs() < 0.02, "{frame}: {progress}");
        }
        assert_eq!(keyboard_progress(-1.), 0.);
        assert_eq!(keyboard_progress(0.5), 1.);
    }

    #[test]
    fn there_is_an_active_window_while_the_user_is_in_the_app() {
        assert_eq!(
            active_window(true, ["first", "second"].into_iter()),
            Some("second")
        );
        assert_eq!(active_window(false, ["first"].into_iter()), None);
        assert_eq!(active_window(true, std::iter::empty::<()>()), None);
    }

    #[test]
    fn the_display_link_can_pause_when_nobody_wants_a_frame() {
        assert!(pauses_after_frame(true, false));
        assert!(!pauses_after_frame(true, true));
        assert!(pauses_after_frame(false, false));
        assert!(pauses_after_frame(false, true));
    }

    #[test]
    fn only_a_docked_keyboard_covers_something() {
        assert_eq!(covered_by_keyboard(852., 516., 336.), 336.);
        // Slid out of the window.
        assert_eq!(covered_by_keyboard(852., 852., 336.), 0.);
        // Floating on an iPad.
        assert_eq!(covered_by_keyboard(1024., 400., 300.), 0.);
        assert_eq!(covered_by_keyboard(852., 0., 0.), 0.);
    }

    #[test]
    fn a_swipe_goes_back_from_a_third_of_the_way_or_when_thrown() {
        assert!(goes_back(0.4, 0.));
        assert!(!goes_back(0.3, 0.));
        assert!(goes_back(0.05, 500.));
        assert!(!goes_back(0.8, -500.));
    }

    #[test]
    fn x_links_open_in_x_app_not_its_web_page() {
        for url in [
            "https://x.com/DiddyDevs/status/1",
            "https://www.x.com/DiddyDevs/status/1?s=20",
            "https://mobile.x.com/DiddyDevs/status/1",
            "http://x.com/i/status/1",
            "https://X.COM./i/status/1",
            "https://x.com:443/i/status/1",
            "https://DiddyDevs@x.com/i/status/1",
            "https://twitter.com/DiddyDevs/status/1",
            "https://www.twitter.com/DiddyDevs/status/1",
            "https://mobile.twitter.com/DiddyDevs/status/1",
        ] {
            assert!(x_link_goes_to_system(url), "{url}");
        }
        for url in [
            "https://example.com/?next=https://x.com/",
            "https://example.com/x.com/status/1",
            "https://x.com.example.com/status/1",
            "https://x.community/status/1",
            "https://x.com@example.com/status/1",
            "ftp://x.com/status/1",
        ] {
            assert!(!x_link_goes_to_system(url), "{url}");
        }
    }

    #[test]
    fn uikit_is_told_when_the_app_changed_something_else() {
        // "a" typed behind three units.
        assert!(!changed_otherwise(3, 3..3, 1, 4, 4..4));
        // A word of three corrected to one of four.
        assert!(!changed_otherwise(7, 4..7, 4, 8, 8..8));
        // ":)" became an emoji, or a field took no line break.
        assert!(changed_otherwise(3, 3..3, 1, 2, 2..2));
        assert!(changed_otherwise(3, 3..3, 1, 3, 3..3));
        // The app put the cursor somewhere else.
        assert!(changed_otherwise(3, 3..3, 1, 4, 0..0));
    }

    #[test]
    fn the_cursor_follows_the_finger_and_stays_in_the_field() {
        let field = (10., 100., 200., 40.);
        let moved = floating_cursor((50., 110.), (0., 0.), (30., 5.), field);
        assert_eq!(moved, (80., 115.));
        let far = floating_cursor((50., 110.), (0., 0.), (900., -900.), field);
        assert_eq!(far, (209.5, 100.5));
    }

    #[test]
    fn a_word_is_found_around_umlauts_and_emoji() {
        let text = "Grüße 👍🏽 Jörg, bis";
        let units = |word: &str| {
            let start = text[..text.find(word).unwrap()].encode_utf16().count();
            start..start + word.encode_utf16().count()
        };
        for word in ["Grüße", "Jörg", "bis"] {
            let range = units(word);
            assert_eq!(word_around(text, range.start), Some(range.clone()));
            assert_eq!(word_around(text, range.start + 2), Some(range.clone()));
            // Behind the last letter it is still that word.
            assert_eq!(word_around(text, range.end), Some(range.clone()));
        }
        assert_eq!(word_around(text, units("👍🏽").start + 2), None);
        assert_eq!(word_around("", 0), None);
    }
}
