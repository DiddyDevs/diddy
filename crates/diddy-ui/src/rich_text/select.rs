//! The rules of selecting text in a message, apart from any pixels.
//!
//! A message is drawn as several text *units* (a paragraph, a heading, a table
//! cell, a code block), each laid out by its own element. A selection runs from
//! one place in one unit to another place in another (or the same) unit, in
//! document order, so it can cross blocks like the selection of a browser.
//! The elements only turn pointer positions into byte offsets of their unit and
//! these rules into painted rectangles and clipboard text.

use std::ops::Range;

use unicode_segmentation::UnicodeSegmentation;

/// A place in a message: a byte offset in one of its text units.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Pos {
    pub unit: usize,
    pub offset: usize,
}

/// How far a press selects: the characters dragged over, whole words after a
/// double click, whole paragraphs after a triple click.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Granularity {
    Char,
    Word,
    Paragraph,
}

/// What the `click_count` of a press selects. More clicks than three stay on
/// paragraphs, as in a browser.
pub fn granularity_of(click_count: usize) -> Granularity {
    match click_count {
        0 | 1 => Granularity::Char,
        2 => Granularity::Word,
        _ => Granularity::Paragraph,
    }
}

/// The bytes of `text` that a click at `offset` selects at `granularity`.
pub fn span_at(text: &str, offset: usize, granularity: Granularity) -> Range<usize> {
    let offset = floor_boundary(text, offset);
    match granularity {
        Granularity::Char => offset..offset,
        Granularity::Word => word_range(text, offset),
        Granularity::Paragraph => paragraph_range(text, offset),
    }
}

/// Whether a segment of a text is a word, not spaces or punctuation.
fn is_word(segment: &str) -> bool {
    segment.chars().any(char::is_alphanumeric)
}

/// The word at `offset`: a Unicode word, so an emoji with its joiners is one
/// word and each ideograph of a Chinese text is its own. Spaces and
/// punctuation between words select as one piece. A click on the right half of
/// a word's last letter lands on the boundary after it; that still means the
/// word, not the space behind it.
pub fn word_range(text: &str, offset: usize) -> Range<usize> {
    if text.is_empty() {
        return 0..0;
    }
    let offset = floor_boundary(text, offset);
    let segments: Vec<(usize, &str)> = text.split_word_bound_indices().collect();
    let mut ix = segments
        .partition_point(|(start, _)| *start <= offset)
        .saturating_sub(1);
    if ix > 0 && segments[ix].0 == offset && !is_word(segments[ix].1) && is_word(segments[ix - 1].1)
    {
        ix -= 1;
    }
    let (start, segment) = segments[ix];
    start..start + segment.len()
}

/// The paragraph at `offset`: the lines between blank lines. A text without
/// blank lines is one paragraph, so a triple click selects a whole message line
/// block, or the part of a code block between two empty lines.
pub fn paragraph_range(text: &str, offset: usize) -> Range<usize> {
    let offset = floor_boundary(text, offset);
    if text[..offset].ends_with('\n') && text[offset..].starts_with('\n') {
        // On a blank line itself.
        return offset..offset;
    }
    let start = text[..offset].rfind("\n\n").map_or(0, |at| at + 2);
    let end = text[offset..]
        .find("\n\n")
        .map_or(text.len(), |at| offset + at);
    start..end
}

/// The largest char boundary of `text` that is at most `offset`.
pub fn floor_boundary(text: &str, offset: usize) -> usize {
    let mut offset = offset.min(text.len());
    while !text.is_char_boundary(offset) {
        offset -= 1;
    }
    offset
}

/// What of `range` is in `part` of a text, counted from where the part starts.
pub fn within(range: &Range<usize>, part: &Range<usize>) -> Option<Range<usize>> {
    let start = range.start.max(part.start);
    let end = range.end.min(part.end);
    (start < end).then(|| start - part.start..end - part.start)
}

/// The selected part of a message: where the press went down and where the
/// pointer is now. The focus may come before the anchor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Selection {
    pub anchor: Pos,
    pub focus: Pos,
}

impl Selection {
    pub fn is_empty(&self) -> bool {
        self.anchor == self.focus
    }

    /// Start and end in document order.
    pub fn ordered(&self) -> (Pos, Pos) {
        if self.anchor <= self.focus {
            (self.anchor, self.focus)
        } else {
            (self.focus, self.anchor)
        }
    }

    /// The bytes of the unit `unit`, of `len` bytes, that are selected.
    pub fn range_in(&self, unit: usize, len: usize) -> Option<Range<usize>> {
        let (start, end) = self.ordered();
        if unit < start.unit || unit > end.unit {
            return None;
        }
        let from = if unit == start.unit { start.offset } else { 0 };
        let to = if unit == end.unit {
            end.offset.min(len)
        } else {
            len
        };
        (from < to).then_some(from..to)
    }
}

/// The selection while the button is held after a press that selected `origin`
/// (a word, a paragraph, or an empty span for a plain press) and the pointer is
/// over `hit`, the span of the same size there. It grows from the far end of
/// `origin`, so the press's own word or paragraph stays selected.
pub fn dragged(origin: (Pos, Pos), hit: (Pos, Pos)) -> Selection {
    if hit.0 < origin.0 {
        Selection {
            anchor: origin.1,
            focus: hit.0,
        }
    } else {
        Selection {
            anchor: origin.0,
            focus: hit.1,
        }
    }
}

/// The box of a unit on screen, in pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

impl Rect {
    pub fn contains(&self, x: f32, y: f32) -> bool {
        (self.left..=self.right).contains(&x) && (self.top..=self.bottom).contains(&y)
    }
}

fn gap(low: f32, high: f32, at: f32) -> f32 {
    if at < low {
        low - at
    } else if at > high {
        at - high
    } else {
        0.
    }
}

/// The unit a pointer at `(x, y)` selects in when dragging, also outside of
/// all units: the one whose rows are the closest, and among those on the same
/// rows (the cells of a table) the closest sideways. The first wins a tie.
pub fn nearest_unit(
    units: impl IntoIterator<Item = Option<Rect>>,
    x: f32,
    y: f32,
) -> Option<usize> {
    units
        .into_iter()
        .enumerate()
        .filter_map(|(ix, rect)| rect.map(|rect| (ix, rect)))
        .min_by(|(_, a), (_, b)| {
            let key = |r: &Rect| (gap(r.top, r.bottom, y), gap(r.left, r.right, x));
            key(a)
                .partial_cmp(&key(b))
                .unwrap_or(std::cmp::Ordering::Equal)
        })
        .map(|(ix, _)| ix)
}

/// A change to a unit's text on its way to the clipboard: what is drawn but
/// is no text (the padding of a pill, a hidden spoiler) is left out, and a
/// custom emoji stands for its shortcode.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Edit {
    pub range: Range<usize>,
    pub with: String,
}

/// `edits` in order and without any inside another one, so [`extract`] can
/// walk them once.
pub fn normalize(mut edits: Vec<Edit>) -> Vec<Edit> {
    edits.sort_by_key(|edit| (edit.range.start, std::cmp::Reverse(edit.range.end)));
    let mut kept: Vec<Edit> = Vec::new();
    for edit in edits {
        match kept.last() {
            Some(last) if edit.range.end <= last.range.end => {}
            _ => kept.push(edit),
        }
    }
    kept
}

/// The text of `range` of `text` with the `edits` applied. An edit that the
/// range touches is applied whole.
pub fn extract(text: &str, edits: &[Edit], range: Range<usize>) -> String {
    let start = floor_boundary(text, range.start);
    let end = floor_boundary(text, range.end);
    let mut out = String::new();
    let mut at = start;
    for edit in edits {
        if edit.range.end <= start || edit.range.start >= end {
            continue;
        }
        if edit.range.start > at {
            out.push_str(&text[at..edit.range.start]);
        }
        out.push_str(&edit.with);
        at = at.max(edit.range.end);
    }
    if at < end {
        out.push_str(&text[at..end]);
    }
    out
}

/// The pieces of a selection, one per unit, as the text to copy: one line per
/// unit, so paragraphs, quoted lines, list items and table cells each get
/// their own. Units with nothing to copy leave no empty line.
pub fn join_units(parts: impl IntoIterator<Item = String>) -> String {
    parts
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pos(unit: usize, offset: usize) -> Pos {
        Pos { unit, offset }
    }

    fn word(text: &str, offset: usize) -> &str {
        &text[word_range(text, offset)]
    }

    #[test]
    fn clicks_select_ever_larger_pieces() {
        assert_eq!(granularity_of(0), Granularity::Char);
        assert_eq!(granularity_of(1), Granularity::Char);
        assert_eq!(granularity_of(2), Granularity::Word);
        assert_eq!(granularity_of(3), Granularity::Paragraph);
        assert_eq!(granularity_of(9), Granularity::Paragraph);
    }

    #[test]
    fn a_double_click_takes_the_word_under_the_pointer() {
        let text = "hello brave world";
        assert_eq!(word(text, 0), "hello");
        assert_eq!(word(text, 8), "brave");
        assert_eq!(word(text, 17), "world");
        // The boundary behind a word still means that word.
        assert_eq!(word(text, 5), "hello");
        // Inside the space, the space.
        assert_eq!(word("a  b", 2), "  ");
        assert_eq!(word("", 0), "");
    }

    #[test]
    fn words_follow_unicode_rules() {
        // An emoji with joiners is one piece, not four.
        let family = "hi 👨‍👩‍👧 there";
        let start = family.find('👨').unwrap();
        assert_eq!(word(family, start), "👨‍👩‍👧");
        // Flags are two regional indicators.
        assert_eq!(word("go 🇩🇪!", 4), "🇩🇪");
        // Accents, apostrophes and digits stay in the word.
        assert_eq!(word("ça va, don't 3.5", 10), "don't");
        assert_eq!(word("ça va, don't 3.5", 14), "3.5");
        assert_eq!(word("München ist", 3), "München");
        // Every Chinese character is a word of its own, as Unicode defines it;
        // katakana run together, hiragana does not.
        assert_eq!(word("你好世界", 3), "好");
        assert_eq!(word("コンニチハ", 3), "コンニチハ");
        // An offset in the middle of a character does not panic.
        assert_eq!(word("你好", 1), "你");
    }

    #[test]
    fn a_triple_click_takes_the_lines_between_blank_lines() {
        let text = "one\ntwo\n\nthree";
        assert_eq!(&text[paragraph_range(text, 1)], "one\ntwo");
        assert_eq!(&text[paragraph_range(text, 6)], "one\ntwo");
        assert_eq!(&text[paragraph_range(text, 10)], "three");
        assert_eq!(&text[paragraph_range(text, 14)], "three");
        assert_eq!(paragraph_range("single line", 4), 0..11);
        assert_eq!(paragraph_range("", 0), 0..0);
        // On the blank line itself nothing is selected.
        assert_eq!(paragraph_range(text, 8), 8..8);
    }

    #[test]
    fn a_plain_press_selects_nothing_yet() {
        assert_eq!(span_at("hello", 3, Granularity::Char), 3..3);
        assert_eq!(span_at("hello world", 8, Granularity::Word), 6..11);
        assert_eq!(span_at("hello world", 8, Granularity::Paragraph), 0..11);
    }

    #[test]
    fn a_selection_covers_the_units_between_its_ends() {
        let selection = Selection {
            anchor: pos(2, 3),
            focus: pos(0, 4),
        };
        assert_eq!(selection.ordered(), (pos(0, 4), pos(2, 3)));
        assert_eq!(selection.range_in(0, 10), Some(4..10));
        assert_eq!(selection.range_in(1, 7), Some(0..7));
        assert_eq!(selection.range_in(2, 9), Some(0..3));
        assert_eq!(selection.range_in(3, 9), None);
        // Units without text and ends at an edge select nothing.
        assert_eq!(selection.range_in(1, 0), None);
        let at_end = Selection {
            anchor: pos(0, 10),
            focus: pos(1, 0),
        };
        assert_eq!(at_end.range_in(0, 10), None);
        assert_eq!(at_end.range_in(1, 5), None);
        assert!(!selection.is_empty());
        assert!(
            Selection {
                anchor: pos(1, 2),
                focus: pos(1, 2)
            }
            .is_empty()
        );
    }

    #[test]
    fn a_part_shows_its_share_of_the_selection() {
        // Selected before, over and after the part.
        assert_eq!(within(&(0..100), &(20..50)), Some(0..30));
        assert_eq!(within(&(30..40), &(20..50)), Some(10..20));
        assert_eq!(within(&(0..25), &(20..50)), Some(0..5));
        assert_eq!(within(&(45..90), &(20..50)), Some(25..30));
        assert_eq!(within(&(0..20), &(20..50)), None);
        assert_eq!(within(&(50..60), &(20..50)), None);
    }

    #[test]
    fn dragging_after_a_double_click_keeps_the_word() {
        let word = (pos(0, 6), pos(0, 11));
        // Forward: from the word's start to the end of the word under the pointer.
        assert_eq!(
            dragged(word, (pos(1, 0), pos(1, 4))),
            Selection {
                anchor: pos(0, 6),
                focus: pos(1, 4)
            }
        );
        // Backward: from the word's end to the start of the word under the pointer.
        assert_eq!(
            dragged(word, (pos(0, 0), pos(0, 5))),
            Selection {
                anchor: pos(0, 11),
                focus: pos(0, 0)
            }
        );
        // Over the word itself it stays selected.
        assert_eq!(
            dragged(word, word),
            Selection {
                anchor: pos(0, 6),
                focus: pos(0, 11)
            }
        );
        // A plain press has an empty origin.
        let at = (pos(0, 3), pos(0, 3));
        assert_eq!(
            dragged(at, (pos(0, 1), pos(0, 1))),
            Selection {
                anchor: pos(0, 3),
                focus: pos(0, 1)
            }
        );
    }

    fn rect(left: f32, top: f32, right: f32, bottom: f32) -> Option<Rect> {
        Some(Rect {
            left,
            top,
            right,
            bottom,
        })
    }

    #[test]
    fn the_pointer_selects_in_the_closest_unit() {
        let units = [
            rect(0., 0., 100., 20.),
            rect(0., 28., 100., 48.),
            None,
            rect(0., 56., 100., 76.),
        ];
        assert_eq!(nearest_unit(units, 10., 30.), Some(1));
        // In the gap between two units: the nearer one, the first on a tie.
        assert_eq!(nearest_unit(units, 10., 22.), Some(0));
        assert_eq!(nearest_unit(units, 10., 26.), Some(1));
        assert_eq!(nearest_unit(units, 10., 24.), Some(0));
        // Above, below and beside everything.
        assert_eq!(nearest_unit(units, 500., -50.), Some(0));
        assert_eq!(nearest_unit(units, -5., 900.), Some(3));
        assert_eq!(nearest_unit([None], 0., 0.), None);
    }

    #[test]
    fn table_cells_on_one_row_are_told_apart_sideways() {
        let cells = [rect(0., 0., 50., 20.), rect(60., 0., 110., 20.)];
        assert_eq!(nearest_unit(cells, 20., 10.), Some(0));
        assert_eq!(nearest_unit(cells, 80., 10.), Some(1));
        assert_eq!(nearest_unit(cells, 200., 10.), Some(1));
        assert!(cells[0].unwrap().contains(10., 10.));
        assert!(!cells[0].unwrap().contains(55., 10.));
    }

    fn edit(range: Range<usize>, with: &str) -> Edit {
        Edit {
            range,
            with: with.to_owned(),
        }
    }

    #[test]
    fn edits_drop_padding_and_name_emoji() {
        // "a", a pill "\u{202f}Ava\u{202f}", " and ", a custom emoji of two spaces.
        let text = "a \u{202f}Ava\u{202f} and \u{a0}\u{a0}";
        let pad = '\u{202f}'.len_utf8();
        let pill = 2..2 + pad + 3 + pad;
        let edits = normalize(vec![
            edit(pill.start..pill.start + pad, ""),
            edit(pill.end - pad..pill.end, ""),
            edit(text.len() - 4..text.len(), ":smile:"),
        ]);
        assert_eq!(extract(text, &edits, 0..text.len()), "a Ava and :smile:");
        // A selection that starts inside the pill's label.
        assert_eq!(
            extract(text, &edits, 2 + pad + 1..text.len()),
            "va and :smile:"
        );
        // One that ends inside the emoji gets all of it.
        assert_eq!(
            extract(text, &edits, 0..text.len() - 2),
            "a Ava and :smile:"
        );
        // And one that stops before it gets none.
        assert_eq!(extract(text, &edits, 0..text.len() - 5), "a Ava and");
    }

    #[test]
    fn nested_edits_are_applied_once() {
        // A hidden spoiler, with padding inside it.
        let text = "x\u{202f}secret\u{202f}y";
        let pad = '\u{202f}'.len_utf8();
        let edits = normalize(vec![
            edit(1..1 + pad, ""),
            edit(1..text.len() - 1, ""),
            edit(text.len() - 1 - pad..text.len() - 1, ""),
        ]);
        assert_eq!(edits.len(), 1);
        assert_eq!(extract(text, &edits, 0..text.len()), "xy");
    }

    #[test]
    fn extracting_survives_offsets_inside_characters() {
        assert_eq!(extract("你好", &[], 1..4), "你");
        assert_eq!(extract("abc", &[], 2..99), "c");
    }

    #[test]
    fn units_become_lines_without_empty_ones() {
        let parts = ["first".to_owned(), String::new(), "second".to_owned()];
        assert_eq!(join_units(parts), "first\nsecond");
        assert_eq!(join_units(Vec::new()), "");
        // Code keeps the newlines it has.
        assert_eq!(
            join_units(["let a = 1;\nlet b = 2;".to_owned(), "after".to_owned()]),
            "let a = 1;\nlet b = 2;\nafter"
        );
    }
}
