//! Pills: ranges of the text that stand for one thing (a mention, a room
//! link) and are drawn as a chip. They move and vanish as one unit; these are
//! the rules, the input only applies them.

use std::ops::Range;

/// The pill Backspace removes with the cursor at `cursor`: the one that ends
/// there or that the cursor is inside of.
pub fn deletion_before(pills: &[Range<usize>], cursor: usize) -> Option<Range<usize>> {
    pills
        .iter()
        .find(|pill| pill.start < cursor && cursor <= pill.end)
        .cloned()
}

/// The pill Delete removes: the one that starts at the cursor or that the
/// cursor is inside of.
pub fn deletion_after(pills: &[Range<usize>], cursor: usize) -> Option<Range<usize>> {
    pills
        .iter()
        .find(|pill| pill.start <= cursor && cursor < pill.end)
        .cloned()
}

/// Where the cursor ends up when it moves to `offset` going `forward` or
/// back: never inside a pill, but on its edge in the direction of travel.
pub fn snap(pills: &[Range<usize>], offset: usize, forward: bool) -> usize {
    match pills
        .iter()
        .find(|pill| pill.start < offset && offset < pill.end)
    {
        Some(pill) if forward => pill.end,
        Some(pill) => pill.start,
        None => offset,
    }
}

/// Moving the cursor or the active end of a selection.
pub fn movement(pills: &[Range<usize>], from: usize, to: usize) -> usize {
    snap(pills, to, to > from)
}

/// What an on-screen keyboard may change when it asks for `range`: it deletes letter by letter
/// and corrects words, but a pill goes as a whole or stays. `None` leaves the text alone, for a
/// keyboard that takes a name for a typing mistake.
pub fn keyboard_edit(
    pills: &[Range<usize>],
    range: Range<usize>,
    deletes: bool,
) -> Option<Range<usize>> {
    let touched = |pill: &&Range<usize>| pill.start < range.end && range.start < pill.end;
    let within = |pill: &Range<usize>| pill.start <= range.start && range.end <= pill.end;
    let mut edit = range.clone();
    for pill in pills.iter().filter(touched) {
        if !deletes && within(pill) {
            return None;
        }
        edit = edit.start.min(pill.start)..edit.end.max(pill.end);
    }
    Some(edit)
}

/// Splits `0..len` into stretches, each flagged whether it is a pill. Pills
/// are expected in order; overlapping or out-of-range ones are skipped.
pub fn segments(len: usize, pills: &[Range<usize>]) -> Vec<(Range<usize>, bool)> {
    let mut out = Vec::new();
    let mut at = 0;
    for pill in pills {
        if pill.start < at || pill.end > len || pill.is_empty() {
            continue;
        }
        if pill.start > at {
            out.push((at..pill.start, false));
        }
        out.push((pill.clone(), true));
        at = pill.end;
    }
    if at < len {
        out.push((at..len, false));
    }
    out
}

#[cfg(test)]
#[allow(clippy::single_range_in_vec_init)] // One pill is a real case, not a mistyped range.
mod tests {
    use super::*;

    #[test]
    fn backspace_after_or_inside_a_pill_removes_it_whole() {
        let pills = [3..8, 10..14];
        assert_eq!(deletion_before(&pills, 8), Some(3..8));
        assert_eq!(deletion_before(&pills, 5), Some(3..8));
        assert_eq!(deletion_before(&pills, 3), None);
        assert_eq!(deletion_before(&pills, 9), None);
    }

    #[test]
    fn delete_before_or_inside_a_pill_removes_it_whole() {
        let pills = [3..8, 10..14];
        assert_eq!(deletion_after(&pills, 3), Some(3..8));
        assert_eq!(deletion_after(&pills, 4), Some(3..8));
        assert_eq!(deletion_after(&pills, 8), None);
        assert_eq!(deletion_after(&pills, 0), None);
    }

    #[test]
    fn a_keyboard_deletes_a_pill_whole_and_corrects_none() {
        let pills = [3..8, 10..14];
        // Its backspace asks for the last letter.
        assert_eq!(keyboard_edit(&pills, 7..8, true), Some(3..8));
        assert_eq!(keyboard_edit(&pills, 8..9, true), Some(8..9));
        assert_eq!(keyboard_edit(&pills, 6..12, true), Some(3..14));
        // A name is no typing mistake, the word after it may be.
        assert_eq!(keyboard_edit(&pills, 3..8, false), None);
        assert_eq!(keyboard_edit(&pills, 4..8, false), None);
        assert_eq!(keyboard_edit(&pills, 14..19, false), Some(14..19));
        assert_eq!(keyboard_edit(&pills, 0..9, false), Some(0..9));
        // Typing between two letters asks for an empty range.
        assert_eq!(keyboard_edit(&pills, 8..8, false), Some(8..8));
    }

    #[test]
    fn the_cursor_never_rests_inside_a_pill() {
        let pills = [3..8];
        assert_eq!(snap(&pills, 5, true), 8);
        assert_eq!(snap(&pills, 5, false), 3);
        assert_eq!(snap(&pills, 3, false), 3);
        assert_eq!(snap(&pills, 8, true), 8);
        assert_eq!(snap(&pills, 1, true), 1);
    }

    #[test]
    fn shift_and_word_motion_select_a_whole_mention() {
        let pills = [3..12];
        assert_eq!(movement(&pills, 12, 11), 3);
        assert_eq!(movement(&pills, 3, 5), 12);
        assert_eq!(movement(&pills, 1, 7), 12);
    }

    #[test]
    fn segments_cover_the_text() {
        assert_eq!(
            segments(12, &[3..8]),
            vec![(0..3, false), (3..8, true), (8..12, false)]
        );
        assert_eq!(segments(5, &[0..5]), vec![(0..5, true)]);
        assert_eq!(segments(4, &[]), vec![(0..4, false)]);
        // Overlapping, empty and out-of-range pills are ignored.
        assert_eq!(
            segments(10, &[2..6, 4..8, 7..7, 9..20]),
            vec![(0..2, false), (2..6, true), (6..10, false)]
        );
    }
}
