use std::ops::Range;

use gpui::prelude::*;
use gpui::{
    Anchor, App, Context, FontWeight, KeyBinding, Window, actions, anchored, deferred, div, px,
};

use super::Workspace;
use crate::components::{Tooltip, focus, h_flex, icon};
use crate::icons::Icon;
use crate::theme::{ActiveTheme as _, font_size, fs};

/// What the toolbar and the hotkeys apply to the selection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Format {
    Bold,
    Italic,
    Underline,
    Strike,
    Code,
    Spoiler,
    Quote,
    CodeBlock,
    OrderedList,
    UnorderedList,
    Heading(u8),
}

/// The text between `range.start` and `range.end` is replaced by `text`, and
/// `selection` (offsets into the new text) is selected afterwards.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Edit {
    pub range: Range<usize>,
    pub text: String,
    pub selection: Range<usize>,
}

/// The characters around the selection for an inline format.
fn markers(format: Format) -> Option<(&'static str, &'static str)> {
    Some(match format {
        Format::Bold => ("**", "**"),
        Format::Italic => ("*", "*"),
        Format::Underline => ("<u>", "</u>"),
        Format::Strike => ("~~", "~~"),
        Format::Code => ("`", "`"),
        Format::Spoiler => ("||", "||"),
        _ => return None,
    })
}

/// Applies `format` to the selection `selection` (byte offsets) of `value`.
/// `None` if the selection is out of range.
pub(super) fn apply(format: Format, value: &str, selection: Range<usize>) -> Option<Edit> {
    if selection.start > selection.end
        || selection.end > value.len()
        || !value.is_char_boundary(selection.start)
        || !value.is_char_boundary(selection.end)
    {
        return None;
    }
    Some(match markers(format) {
        Some((open, close)) => toggle_inline(value, selection, open, close),
        None => toggle_block(format, value, selection),
    })
}

/// Wraps the selection in `open` and `close`, or removes them if they are
/// already there (inside or just around the selection). With nothing selected
/// the pair is inserted and the cursor lands between the markers.
fn toggle_inline(value: &str, selection: Range<usize>, open: &str, close: &str) -> Edit {
    if let Some(edit) = inline_removal(value, selection.clone(), open, close) {
        return edit;
    }
    let selected = &value[selection.clone()];
    let text = format!("{open}{selected}{close}");
    let inner = open.len()..open.len() + selected.len();
    Edit {
        range: selection,
        text,
        selection: inner,
    }
}

/// Takes `open` and `close` away if they stand inside or just around the
/// selection. `None` if they do not.
fn inline_removal(value: &str, selection: Range<usize>, open: &str, close: &str) -> Option<Edit> {
    let (start, end) = (selection.start, selection.end);
    let selected = &value[selection.clone()];
    // A single `*` is also part of `**`, which is bold, not italic.
    let is_single_star = open == "*" && close == "*";
    let doubled = |text: &str| is_single_star && (text.starts_with("**") || text.ends_with("**"));
    // The markers are inside the selection: `**word**` selected.
    if selected.len() >= open.len() + close.len()
        && selected.starts_with(open)
        && selected.ends_with(close)
        && !doubled(selected)
    {
        let inner = &selected[open.len()..selected.len() - close.len()];
        return Some(Edit {
            range: selection,
            text: inner.to_owned(),
            selection: 0..inner.len(),
        });
    }
    // The markers stand just around the selection: `**` + `word` + `**`.
    let before = &value[..start];
    let after = &value[end..];
    if before.ends_with(open)
        && after.starts_with(close)
        && !(is_single_star && (before.ends_with("**") || after.starts_with("**")))
    {
        let range = start - open.len()..end + close.len();
        return Some(Edit {
            range,
            text: selected.to_owned(),
            selection: 0..selected.len(),
        });
    }
    // The selection sits somewhere inside a pair on its line: `**wo|rd**`.
    let (open_at, close_at) = enclosing_pair(value, selection, open, close)?;
    let inner = &value[open_at + open.len()..close_at];
    Some(Edit {
        range: open_at..close_at + close.len(),
        text: inner.to_owned(),
        selection: start - open_at - open.len()..end - open_at - open.len(),
    })
}

/// Where `marker` stands in `text`, in order. Stars count by their runs, so
/// `**` is not two italic markers; a run of three or more is both bold and
/// italic, which this does not take apart (`None`).
fn marker_positions(text: &str, marker: &str) -> Option<Vec<usize>> {
    if !marker.starts_with('*') {
        return Some(text.match_indices(marker).map(|(at, _)| at).collect());
    }
    let mut found = Vec::new();
    let mut at = 0;
    while let Some(next) = text[at..].find('*') {
        let run_start = at + next;
        let run = text[run_start..].len() - text[run_start..].trim_start_matches('*').len();
        if run >= 3 {
            return None;
        }
        if run == marker.len() {
            found.push(run_start);
        }
        at = run_start + run;
    }
    Some(found)
}

/// The opening and closing markers of the pair the selection sits inside, on
/// one line. `None` if it is not inside one.
fn enclosing_pair(
    value: &str,
    selection: Range<usize>,
    open: &str,
    close: &str,
) -> Option<(usize, usize)> {
    let (start, end) = (selection.start, selection.end);
    if value[start..end].contains('\n') {
        return None;
    }
    let line = line_start(value, start);
    let before = &value[line..start];
    let after = &value[end..line_end(value, end)];
    if open == close {
        let opens = marker_positions(before, open)?;
        // An even count means every pair before the selection is closed.
        if opens.len() % 2 == 0 {
            return None;
        }
        let close_at = *marker_positions(after, close)?.first()?;
        Some((line + opens.last()?, end + close_at))
    } else {
        let open_at = before.rfind(open)?;
        if before[open_at..].contains(close) {
            return None;
        }
        Some((line + open_at, end + after.find(close)?))
    }
}

/// Start of the line `offset` is on.
fn line_start(value: &str, offset: usize) -> usize {
    value[..offset].rfind('\n').map_or(0, |at| at + 1)
}

/// End of the line `offset` is on, before its line break.
fn line_end(value: &str, offset: usize) -> usize {
    value[offset..]
        .find('\n')
        .map_or(value.len(), |at| offset + at)
}

/// The prefix a list item of the numbered kind starts with: `12. `.
fn ordered_prefix_len(line: &str) -> Option<usize> {
    let digits = line.chars().take_while(char::is_ascii_digit).count();
    (digits > 0 && line[digits..].starts_with(". ")).then_some(digits + 2)
}

fn heading_prefix_len(line: &str) -> Option<(u8, usize)> {
    let hashes = line.chars().take_while(|ch| *ch == '#').count();
    ((1..=6).contains(&hashes) && line[hashes..].starts_with(' '))
        .then_some((hashes as u8, hashes + 1))
}

fn unordered_prefix_len(line: &str) -> Option<usize> {
    ["- ", "* ", "+ "]
        .iter()
        .find(|prefix| line.starts_with(**prefix))
        .map(|prefix| prefix.len())
}

fn quote_prefix_len(line: &str) -> Option<usize> {
    line.starts_with("> ").then_some(2)
}

/// Prefix of a line for the line-based formats, and how long the existing one is.
fn existing_prefix(format: Format, line: &str) -> Option<usize> {
    match format {
        Format::Quote => quote_prefix_len(line),
        Format::OrderedList => ordered_prefix_len(line),
        Format::UnorderedList => unordered_prefix_len(line),
        Format::Heading(level) => {
            heading_prefix_len(line).and_then(|(found, len)| (found == level).then_some(len))
        }
        _ => None,
    }
}

/// The prefix of a *different* block format that a switch replaces.
fn other_prefix_len(format: Format, line: &str) -> usize {
    let found = match format {
        Format::OrderedList => unordered_prefix_len(line),
        Format::UnorderedList => ordered_prefix_len(line),
        Format::Heading(_) => heading_prefix_len(line).map(|(_, len)| len),
        _ => None,
    };
    found.unwrap_or(0)
}

fn prefix_for(format: Format, index: usize) -> String {
    match format {
        Format::Quote => "> ".to_owned(),
        Format::OrderedList => format!("{}. ", index + 1),
        Format::UnorderedList => "- ".to_owned(),
        Format::Heading(level) => format!("{} ", "#".repeat(usize::from(level.clamp(1, 6)))),
        _ => String::new(),
    }
}

/// Line-based formats act on every line the selection touches.
fn toggle_block(format: Format, value: &str, selection: Range<usize>) -> Edit {
    let block_start = line_start(value, selection.start);
    // A selection ending right after a line break does not include the next line.
    let last = if selection.end > selection.start && value[..selection.end].ends_with('\n') {
        selection.end - 1
    } else {
        selection.end
    };
    let block_end = line_end(value, last);
    let block = &value[block_start..block_end];

    if format == Format::CodeBlock {
        return toggle_code_block(value, selection, block_start, block_end);
    }

    let lines: Vec<&str> = block.split('\n').collect();
    let all_prefixed = lines
        .iter()
        .all(|line| existing_prefix(format, line).is_some());
    let mut out = Vec::with_capacity(lines.len());
    for (index, line) in lines.iter().enumerate() {
        if all_prefixed {
            let len = existing_prefix(format, line).unwrap_or(0);
            out.push(line[len..].to_owned());
        } else {
            let rest = match existing_prefix(format, line) {
                // Already in this format: leave it, so one line does not get two prefixes.
                Some(len) => &line[len..],
                None => &line[other_prefix_len(format, line)..],
            };
            out.push(format!("{}{rest}", prefix_for(format, index)));
        }
    }
    let text = out.join("\n");
    let selection = if selection.is_empty() {
        // Keep the cursor at the same place in the line's own text.
        let line = &lines[0];
        let old_prefix = if all_prefixed {
            existing_prefix(format, line).unwrap_or(0)
        } else {
            match existing_prefix(format, line) {
                Some(len) => len,
                None => other_prefix_len(format, line),
            }
        };
        let new_prefix = text.len() - line[old_prefix..].len();
        let in_line = selection.start - block_start;
        let at = new_prefix + in_line.saturating_sub(old_prefix);
        at..at
    } else {
        0..text.len()
    };
    Edit {
        range: block_start..block_end,
        text,
        selection,
    }
}

/// A fenced block around the lines, or the fence taken away if the lines are one.
fn toggle_code_block(
    value: &str,
    selection: Range<usize>,
    block_start: usize,
    block_end: usize,
) -> Edit {
    let block = &value[block_start..block_end];
    let lines: Vec<&str> = block.split('\n').collect();
    let fenced = lines.len() >= 2
        && lines[0].starts_with("```")
        && lines[lines.len() - 1].trim_end() == "```";
    if fenced {
        let inner = lines[1..lines.len() - 1].join("\n");
        let len = inner.len();
        return Edit {
            range: block_start..block_end,
            text: inner,
            selection: 0..len,
        };
    }
    let text = format!("```\n{block}\n```");
    let selection = if selection.is_empty() && block.is_empty() {
        4..4
    } else {
        4..4 + block.len()
    };
    Edit {
        range: block_start..block_end,
        text,
        selection,
    }
}

/// The inline formats in the order "Exit formatting" looks for them: bold
/// before italic, since `**` also holds a `*`.
const INLINE: [Format; 6] = [
    Format::Bold,
    Format::Underline,
    Format::Strike,
    Format::Code,
    Format::Spoiler,
    Format::Italic,
];

/// Applies `edit` to `text` and gives the selection in the new text.
fn applied(text: &mut String, edit: Edit) -> Range<usize> {
    let start = edit.range.start;
    text.replace_range(edit.range, &edit.text);
    start + edit.selection.start..start + edit.selection.end
}

/// Takes the inline markers standing around (or inside) the selection away,
/// all of them. `None` if there are none.
fn strip_inline(value: &str, selection: Range<usize>) -> Option<(String, Range<usize>)> {
    let mut text = value.to_owned();
    let mut selection = selection;
    let mut changed = false;
    // Every pass takes one pair away, so this ends.
    'pass: loop {
        for format in INLINE {
            let (open, close) = markers(format)?;
            if let Some(edit) = inline_removal(&text, selection.clone(), open, close) {
                selection = applied(&mut text, edit);
                changed = true;
                continue 'pass;
            }
        }
        break;
    }
    changed.then_some((text, selection))
}

/// Length of the quote, list or heading prefix `line` starts with.
fn any_prefix_len(line: &str) -> Option<usize> {
    quote_prefix_len(line)
        .or_else(|| ordered_prefix_len(line))
        .or_else(|| unordered_prefix_len(line))
        .or_else(|| heading_prefix_len(line).map(|(_, len)| len))
}

/// Takes the quote, list and heading prefixes off the lines the selection
/// touches. `None` if none of them has one.
fn strip_prefixes(value: &str, selection: Range<usize>) -> Option<(String, Range<usize>)> {
    let block_start = line_start(value, selection.start);
    let last = if selection.end > selection.start && value[..selection.end].ends_with('\n') {
        selection.end - 1
    } else {
        selection.end
    };
    let block_end = line_end(value, last);
    let lines: Vec<&str> = value[block_start..block_end].split('\n').collect();
    if lines.iter().all(|line| any_prefix_len(line).is_none()) {
        return None;
    }
    let stripped: Vec<&str> = lines
        .iter()
        .map(|line| &line[any_prefix_len(line).unwrap_or(0)..])
        .collect();
    let block = stripped.join("\n");
    let new_selection = if selection.is_empty() {
        // The cursor keeps its place in the line's own text.
        let removed = any_prefix_len(lines[0]).unwrap_or(0);
        let at = block_start + (selection.start - block_start).saturating_sub(removed);
        at..at
    } else {
        block_start..block_start + block.len()
    };
    let mut text = value.to_owned();
    text.replace_range(block_start..block_end, &block);
    Some((text, new_selection))
}

/// Takes away the code fence around the line the cursor is on. `None` if the
/// cursor is not inside a fenced block.
fn strip_fence(value: &str, selection: Range<usize>) -> Option<(String, Range<usize>)> {
    // Byte ranges of the lines, with their line break.
    let mut lines = Vec::new();
    let mut at = 0;
    for line in value.split_inclusive('\n') {
        lines.push(at..at + line.len());
        at += line.len();
    }
    let cursor_line = lines
        .iter()
        .position(|line| selection.start < line.end || line.end == value.len())?;
    let fences: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter(|(_, line)| value[(*line).clone()].starts_with("```"))
        .map(|(index, _)| index)
        .collect();
    // Fences pair up in order; an opener nothing closes runs to the end.
    let (open, close) = fences
        .chunks(2)
        .map(|pair| (pair[0], pair.get(1).copied()))
        .find(|(open, close)| {
            *open <= cursor_line && close.is_none_or(|close| cursor_line <= close)
        })?;
    let mut text = value.to_owned();
    let mut cursor = selection.start;
    let mut selection_end = selection.end;
    // The closing fence goes first, so the opening one's offsets stay right.
    let mut remove = |range: Range<usize>, text: &mut String| {
        // A last line without a line break takes the break before it along.
        let range = if !value[range.clone()].ends_with('\n') && range.start > 0 {
            range.start - 1..range.end
        } else {
            range
        };
        let shift = |offset: usize| {
            if offset >= range.end {
                offset - range.len()
            } else {
                offset.min(range.start)
            }
        };
        cursor = shift(cursor);
        selection_end = shift(selection_end);
        text.replace_range(range, "");
    };
    if let Some(close) = close {
        remove(lines[close].clone(), &mut text);
    }
    remove(lines[open].clone(), &mut text);
    Some((text, cursor..selection_end))
}

/// What "Exit formatting" (and Escape or Ctrl/⌘ + E) does, like the previous
/// client: the inline formats around the selection go first; with none, the
/// line's quote, list or heading, or the code block it is in. `None` if there
/// is no formatting to leave.
pub(super) fn exit(value: &str, selection: Range<usize>) -> Option<Edit> {
    if selection.start > selection.end
        || selection.end > value.len()
        || !value.is_char_boundary(selection.start)
        || !value.is_char_boundary(selection.end)
    {
        return None;
    }
    let (text, new_selection) = strip_inline(value, selection.clone())
        .or_else(|| strip_prefixes(value, selection.clone()))
        .or_else(|| strip_fence(value, selection))?;
    Some(difference(value, &text, new_selection))
}

/// The smallest edit that turns `old` into `new`, with `selection` (offsets
/// into `new`) inside its range.
fn difference(old: &str, new: &str, selection: Range<usize>) -> Edit {
    let mut prefix = old
        .char_indices()
        .zip(new.chars())
        .find(|((_, a), b)| a != b)
        .map_or(old.len().min(new.len()), |((at, _), _)| at)
        .min(selection.start);
    while !new.is_char_boundary(prefix) {
        prefix -= 1;
    }
    let mut suffix = old[prefix..]
        .chars()
        .rev()
        .zip(new[prefix..].chars().rev())
        .take_while(|(a, b)| a == b)
        .map(|(a, _)| a.len_utf8())
        .sum::<usize>()
        .min(new.len() - selection.end);
    while !new.is_char_boundary(new.len() - suffix) || !old.is_char_boundary(old.len() - suffix) {
        suffix -= 1;
    }
    Edit {
        range: prefix..old.len() - suffix,
        text: new[prefix..new.len() - suffix].to_owned(),
        selection: selection.start - prefix..selection.end - prefix,
    }
}

pub(super) fn is_active(format: Format, value: &str, selection: Range<usize>) -> bool {
    if selection.start > selection.end
        || selection.end > value.len()
        || !value.is_char_boundary(selection.start)
        || !value.is_char_boundary(selection.end)
    {
        return false;
    }
    match (format, markers(format)) {
        (_, Some((open, close))) => inline_removal(value, selection, open, close).is_some(),
        (Format::CodeBlock, None) => strip_fence(value, selection).is_some(),
        (_, None) => {
            let start = line_start(value, selection.start);
            existing_prefix(format, &value[start..line_end(value, selection.start)]).is_some()
        }
    }
}

/// The heading level of the line the cursor is on, for the heading button.
pub(super) fn heading_level(value: &str, cursor: usize) -> Option<u8> {
    if cursor > value.len() || !value.is_char_boundary(cursor) {
        return None;
    }
    let start = line_start(value, cursor);
    heading_prefix_len(&value[start..line_end(value, cursor)]).map(|(level, _)| level)
}

pub(super) fn shortcut(format: Format, mac: bool) -> String {
    let key = match format {
        Format::Bold => "B",
        Format::Italic => "I",
        Format::Underline => "U",
        Format::Strike => "S",
        Format::Code => "[",
        Format::Spoiler => "H",
        Format::Quote => "'",
        Format::CodeBlock => ";",
        Format::OrderedList => "7",
        Format::UnorderedList => "8",
        Format::Heading(1) => "1",
        Format::Heading(2) => "2",
        Format::Heading(_) => "3",
    };
    format!("{} + {key}", if mac { "⌘" } else { "Ctrl" })
}

/// The old toolbar's tooltip title of a format.
pub(super) fn title(format: Format) -> &'static str {
    match format {
        Format::Bold => diddy_i18n::t!("Bold"),
        Format::Italic => diddy_i18n::t!("Italic"),
        Format::Underline => diddy_i18n::t!("Underline"),
        Format::Strike => diddy_i18n::t!("Strike Through"),
        Format::Code => diddy_i18n::t!("Inline Code"),
        Format::Spoiler => diddy_i18n::t!("Spoiler"),
        Format::Quote => diddy_i18n::t!("Block Quote"),
        Format::CodeBlock => diddy_i18n::t!("Block Code"),
        Format::OrderedList => diddy_i18n::t!("Ordered List"),
        Format::UnorderedList => diddy_i18n::t!("Unordered List"),
        Format::Heading(1) => diddy_i18n::t!("Heading 1"),
        Format::Heading(2) => diddy_i18n::t!("Heading 2"),
        Format::Heading(_) => diddy_i18n::t!("Heading 3"),
    }
}

fn glyph(format: Format) -> Icon {
    match format {
        Format::Bold => Icon::Bold,
        Format::Italic => Icon::Italic,
        Format::Underline => Icon::Underline,
        Format::Strike => Icon::Strike,
        Format::Code => Icon::Code,
        Format::Spoiler => Icon::EyeBlind,
        Format::Quote => Icon::BlockQuote,
        Format::CodeBlock => Icon::BlockCode,
        Format::OrderedList => Icon::OrderList,
        Format::UnorderedList => Icon::UnorderList,
        Format::Heading(1) => Icon::Heading1,
        Format::Heading(2) => Icon::Heading2,
        Format::Heading(_) => Icon::Heading3,
    }
}

actions!(
    composer,
    [
        FormatBold,
        FormatItalic,
        FormatUnderline,
        FormatStrike,
        FormatCode,
        FormatSpoiler,
        FormatQuote,
        FormatCodeBlock,
        FormatOrderedList,
        FormatUnorderedList,
        FormatHeading1,
        FormatHeading2,
        FormatHeading3,
        ExitFormatting,
    ]
);

/// Key context of the composer card; the formatting hotkeys apply inside it.
pub(super) const CONTEXT: &str = "Composer";

/// A key with Ctrl, or ⌘ on macOS.
#[cfg(target_os = "macos")]
macro_rules! chord {
    ($key:literal) => {
        concat!("cmd-", $key)
    };
}
#[cfg(not(target_os = "macos"))]
macro_rules! chord {
    ($key:literal) => {
        concat!("ctrl-", $key)
    };
}

pub(crate) fn bind_keys(cx: &mut App) {
    let c = Some(CONTEXT);
    cx.bind_keys([
        KeyBinding::new(chord!("b"), FormatBold, c),
        KeyBinding::new(chord!("i"), FormatItalic, c),
        KeyBinding::new(chord!("u"), FormatUnderline, c),
        KeyBinding::new(chord!("s"), FormatStrike, c),
        KeyBinding::new(chord!("["), FormatCode, c),
        KeyBinding::new(chord!("h"), FormatSpoiler, c),
        KeyBinding::new(chord!("7"), FormatOrderedList, c),
        KeyBinding::new(chord!("8"), FormatUnorderedList, c),
        KeyBinding::new(chord!("'"), FormatQuote, c),
        KeyBinding::new(chord!(";"), FormatCodeBlock, c),
        KeyBinding::new(chord!("1"), FormatHeading1, c),
        KeyBinding::new(chord!("2"), FormatHeading2, c),
        KeyBinding::new(chord!("3"), FormatHeading3, c),
        KeyBinding::new(chord!("e"), ExitFormatting, c),
    ]);
}

const INLINE_FORMATS: [Format; 6] = [
    Format::Bold,
    Format::Italic,
    Format::Underline,
    Format::Strike,
    Format::Code,
    Format::Spoiler,
];

const BLOCK_FORMATS: [Format; 4] = [
    Format::Quote,
    Format::CodeBlock,
    Format::OrderedList,
    Format::UnorderedList,
];

/// Active-format flags computed once per `(content_version, selection)` for
/// the composer's formatting toolbar so 500 ms cursor blinks do not rescan the
/// text.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct ToolbarState {
    pub can_exit: bool,
    pub heading: Option<u8>,
    pub in_code_block: bool,
    pub inline_active: [bool; 6],
    pub block_active: [bool; 4],
}

impl ToolbarState {
    pub(super) fn of(value: &str, selection: Range<usize>) -> Self {
        let can_exit = exit(value, selection.clone()).is_some();
        let heading = heading_level(value, selection.start);
        let in_code_block = is_active(Format::CodeBlock, value, selection.clone());
        let inline_active = if in_code_block {
            [false; 6]
        } else {
            INLINE_FORMATS.map(|format| is_active(format, value, selection.clone()))
        };
        let block_active = BLOCK_FORMATS.map(|format| is_active(format, value, selection.clone()));
        Self {
            can_exit,
            heading,
            in_code_block,
            inline_active,
            block_active,
        }
    }

    fn is_format_active(&self, format: Format) -> bool {
        if let Some(ix) = INLINE_FORMATS.iter().position(|f| *f == format) {
            return self.inline_active[ix];
        }
        if let Some(ix) = BLOCK_FORMATS.iter().position(|f| *f == format) {
            return self.block_active[ix];
        }
        match format {
            Format::Heading(level) => self.heading == Some(level),
            _ => false,
        }
    }
}

impl Workspace {
    fn toolbar_state(&self, cx: &App) -> ToolbarState {
        let composer = self.composer.read(cx);
        let version = composer.content_version();
        let selection = composer.selection();
        if let Some((cached_version, cached_selection, state)) =
            self.toolbar_cache.borrow().as_ref()
            && *cached_version == version
            && *cached_selection == selection
        {
            return *state;
        }
        let state = ToolbarState::of(composer.value(), selection.clone());
        *self.toolbar_cache.borrow_mut() = Some((version, selection, state));
        state
    }

    /// Applies `format` to the selection of the composer.
    pub(super) fn format_selection(
        &mut self,
        format: Format,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (value, selection) = self.composer_text(cx);
        let edit = apply(format, &value, selection);
        self.apply_edit(edit, window, cx);
    }

    /// Leaves the formatting at the cursor, like the old "Exit" button.
    /// `false` if there was none.
    pub(super) fn exit_formatting(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let (value, selection) = self.composer_text(cx);
        let edit = exit(&value, selection);
        let found = edit.is_some();
        self.apply_edit(edit, window, cx);
        found
    }

    fn composer_text(&self, cx: &App) -> (String, Range<usize>) {
        let composer = self.composer.read(cx);
        (composer.value().to_owned(), composer.selection())
    }

    fn apply_edit(&mut self, edit: Option<Edit>, window: &mut Window, cx: &mut Context<Self>) {
        use gpui::Focusable as _;
        self.heading_menu_open = false;
        let Some(edit) = edit else {
            return;
        };
        let start = edit.range.start;
        self.composer.update(cx, |input, cx| {
            input.replace_range(edit.range, &edit.text, window, cx);
            input.select_range(
                start + edit.selection.start..start + edit.selection.end,
                window,
                cx,
            );
        });
        self.composer.focus_handle(cx).focus(window, cx);
        cx.notify();
    }

    /// The listeners of the hotkeys, for the composer card.
    pub(super) fn format_actions(&self, el: gpui::Div, cx: &mut Context<Self>) -> gpui::Div {
        let mut el = el;
        macro_rules! hook {
            ($action:ty, $format:expr) => {
                el = el.on_action(cx.listener(|this, _: &$action, window, cx| {
                    this.format_selection($format, window, cx)
                }));
            };
        }
        hook!(FormatBold, Format::Bold);
        hook!(FormatItalic, Format::Italic);
        hook!(FormatUnderline, Format::Underline);
        hook!(FormatStrike, Format::Strike);
        hook!(FormatCode, Format::Code);
        hook!(FormatSpoiler, Format::Spoiler);
        hook!(FormatQuote, Format::Quote);
        hook!(FormatCodeBlock, Format::CodeBlock);
        hook!(FormatOrderedList, Format::OrderedList);
        hook!(FormatUnorderedList, Format::UnorderedList);
        hook!(FormatHeading1, Format::Heading(1));
        hook!(FormatHeading2, Format::Heading(2));
        hook!(FormatHeading3, Format::Heading(3));
        el.on_action(cx.listener(|this, _: &ExitFormatting, window, cx| {
            this.exit_formatting(window, cx);
        }))
    }

    pub(super) fn render_format_toolbar(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let theme = cx.theme().clone();
        let hover = theme.list_hover;
        let mac = cfg!(target_os = "macos");
        let state = self.toolbar_state(cx);
        let can_exit = state.can_exit;
        let heading = state.heading;
        let markdown = crate::settings::markdown(cx);
        let separator = || {
            div()
                .w(px(1.))
                .h(px(12.))
                .mx(px(4.))
                .flex_none()
                .bg(theme.foreground.opacity(0.10))
        };
        // A toolbar button: 28 px, 18 px glyph, reachable with Tab.
        let ring_theme = theme.clone();
        let base = move |id: (&'static str, usize), tip: String, pressed: bool| {
            let button = div()
                .id(id)
                .h(px(28.))
                .min_w(px(28.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(crate::theme::radius::SMALL)
                .text_color(
                    ring_theme
                        .foreground
                        .opacity(if pressed { 1. } else { 0.7 }),
                )
                .when(pressed, |el| el.bg(ring_theme.list_active))
                .hover(move |el| el.bg(hover))
                .tooltip(move |_, cx| Tooltip::text(tip.clone(), cx));
            focus::control(button, &ring_theme).cursor_pointer()
        };
        let tip = |format: Format| format!("{}  {}", title(format), shortcut(format, mac));
        // Inside a code block the inline formats are off, as in the old editor.
        let in_code_block = state.in_code_block;
        let button = |index: usize, format: Format, cx: &mut Context<Self>| {
            let disabled = in_code_block && markers(format).is_some();
            let pressed = !disabled && state.is_format_active(format);
            base(("format", index), tip(format), pressed)
                .child(icon(glyph(format), px(18.)))
                .when(disabled, |el| el.opacity(0.5).cursor_default())
                .when(!disabled, |el| {
                    el.on_click(cx.listener(move |this, _, window, cx| {
                        this.format_selection(format, window, cx)
                    }))
                })
        };
        let inline = INLINE_FORMATS;
        let block = BLOCK_FORMATS;

        // The heading button shows the line's level and a cross that takes the
        // heading away; without one it opens the menu of the three levels.
        let heading_button = base(
            ("format", 100),
            diddy_i18n::t!("Heading").to_owned(),
            heading.is_some(),
        )
        .px(px(6.))
        .gap(px(2.))
        .child(icon(
            glyph(Format::Heading(heading.unwrap_or(1).clamp(1, 3))),
            px(18.),
        ))
        .child(icon(
            if heading.is_some() {
                Icon::Cross
            } else {
                Icon::ChevronBottom
            },
            px(14.),
        ))
        .on_click(cx.listener(move |this, _, window, cx| match heading {
            Some(level) => this.format_selection(Format::Heading(level), window, cx),
            None => {
                this.heading_menu_open = !this.heading_menu_open;
                cx.notify();
            }
        }));
        let heading_menu = self.heading_menu_open.then(|| {
            deferred(
                anchored()
                    .anchor(Anchor::BottomLeft)
                    .offset(gpui::point(px(0.), px(-5.)))
                    .snap_to_window_with_margin(px(8.))
                    .child(
                        h_flex()
                            .id("heading-menu")
                            .occlude()
                            .p(px(4.))
                            .gap(px(2.))
                            .rounded(crate::theme::radius::ROW)
                            .border_1()
                            .border_color(theme.rim)
                            .bg(theme.menu)
                            .shadow(theme.shadow_2())
                            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                                this.heading_menu_open = false;
                                cx.notify();
                            }))
                            .children((1..=3).map(|level| {
                                button(200 + usize::from(level), Format::Heading(level), cx)
                            })),
                    ),
            )
            .with_priority(2)
        });

        let exit_button = can_exit.then(|| {
            let tip = diddy_i18n::t!(
                "Exit Formatting  Escape, {{modifier}} + E",
                modifier = if mac { "⌘" } else { "Ctrl" }
            );
            h_flex().child(separator()).child(
                base(("format", 300), tip, false)
                    .px(px(8.))
                    .child(diddy_i18n::t!("Exit \u{2726}"))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.exit_formatting(window, cx);
                    })),
            )
        });

        // The Markdown switch: filled while on, like the old one (a 28 px button).
        let markdown_button = base(
            ("format", 400),
            if markdown {
                diddy_i18n::t!("Disable Markdown")
            } else {
                diddy_i18n::t!("Enable Markdown")
            }
            .to_owned(),
            false,
        )
        .child(icon(Icon::Markdown, px(18.)).filled(markdown))
        .on_click(cx.listener(|_, _, _, cx| {
            crate::settings::edit(cx, |settings| {
                settings.markdown_formatting = !settings.markdown_formatting;
            });
            cx.notify();
        }));

        h_flex()
            .flex_wrap()
            .px(px(7.))
            .py(px(4.))
            .gap(px(2.))
            .border_t_1()
            .border_color(theme.border)
            .text_size(fs(font_size::BODY))
            .font_weight(FontWeight::MEDIUM)
            .children(
                inline
                    .iter()
                    .enumerate()
                    .map(|(index, format)| button(index, *format, cx)),
            )
            .child(separator())
            .children(
                block
                    .iter()
                    .enumerate()
                    .map(|(index, format)| button(index + inline.len(), *format, cx)),
            )
            .child(
                div()
                    .relative()
                    .child(heading_button)
                    .children(heading_menu),
            )
            .children(exit_button)
            .child(div().flex_1())
            .child(markdown_button)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Applies the edit like the glue does and returns the text and selection.
    fn run(format: Format, value: &str, selection: Range<usize>) -> (String, Range<usize>) {
        let edit = apply(format, value, selection).expect("valid selection");
        let mut text = value.to_owned();
        text.replace_range(edit.range.clone(), &edit.text);
        let start = edit.range.start;
        (
            text,
            start + edit.selection.start..start + edit.selection.end,
        )
    }

    #[test]
    fn wraps_the_selection() {
        assert_eq!(
            run(Format::Bold, "say hello now", 4..9),
            ("say **hello** now".into(), 6..11)
        );
        assert_eq!(run(Format::Italic, "word", 0..4), ("*word*".into(), 1..5));
        assert_eq!(run(Format::Underline, "word", 0..4).0, "<u>word</u>");
        assert_eq!(run(Format::Strike, "word", 0..4).0, "~~word~~");
        assert_eq!(run(Format::Code, "word", 0..4).0, "`word`");
        assert_eq!(run(Format::Spoiler, "word", 0..4).0, "||word||");
    }

    #[test]
    fn toolbar_state_matches_direct_format_queries() {
        for (value, selection) in [
            ("plain text", 3..3),
            ("say **bold** here", 6..10),
            ("## heading", 4..4),
            ("```\ncode\n```", 4..8),
        ] {
            let state = ToolbarState::of(value, selection.clone());
            assert_eq!(state.can_exit, exit(value, selection.clone()).is_some());
            assert_eq!(state.heading, heading_level(value, selection.start));
            assert_eq!(
                state.in_code_block,
                is_active(Format::CodeBlock, value, selection.clone())
            );
            for format in INLINE_FORMATS {
                let expected = !state.in_code_block && is_active(format, value, selection.clone());
                assert_eq!(state.is_format_active(format), expected);
            }
            for format in BLOCK_FORMATS {
                assert_eq!(
                    state.is_format_active(format),
                    is_active(format, value, selection.clone())
                );
            }
        }
    }

    #[test]
    fn an_empty_selection_puts_the_cursor_between_the_markers() {
        assert_eq!(run(Format::Bold, "ab", 1..1), ("a****b".into(), 3..3));
        assert_eq!(run(Format::Code, "", 0..0), ("``".into(), 1..1));
        assert_eq!(run(Format::Underline, "", 0..0), ("<u></u>".into(), 3..3));
    }

    #[test]
    fn a_second_press_takes_the_markers_away() {
        // Markers inside the selection.
        assert_eq!(run(Format::Bold, "a **b** c", 2..7), ("a b c".into(), 2..3));
        // Markers just around the selection.
        assert_eq!(run(Format::Bold, "a **b** c", 4..5), ("a b c".into(), 2..3));
        // An empty pair goes away as well.
        assert_eq!(run(Format::Bold, "a ****", 4..4), ("a ".into(), 2..2));
    }

    #[test]
    fn italic_is_not_confused_with_bold() {
        assert_eq!(run(Format::Italic, "**b**", 2..3), ("***b***".into(), 3..4));
        assert_eq!(run(Format::Italic, "**b**", 0..5).0, "***b***");
        assert_eq!(run(Format::Italic, "*b*", 1..2).0, "b");
    }

    #[test]
    fn selections_inside_multibyte_text_are_kept_whole() {
        assert_eq!(run(Format::Bold, "äö", 0..2).0, "**ä**ö");
        assert_eq!(apply(Format::Bold, "äö", 1..2), None);
        assert_eq!(apply(Format::Bold, "ab", 1..5), None);
    }

    #[test]
    fn quotes_and_lists_prefix_every_selected_line() {
        assert_eq!(
            run(Format::Quote, "one\ntwo\nthree", 0..7),
            ("> one\n> two\nthree".into(), 0..11)
        );
        assert_eq!(run(Format::UnorderedList, "a\nb", 0..3).0, "- a\n- b");
        assert_eq!(
            run(Format::OrderedList, "a\nb\nc", 0..5).0,
            "1. a\n2. b\n3. c"
        );
    }

    #[test]
    fn a_collapsed_cursor_formats_its_own_line_and_stays_put() {
        assert_eq!(
            run(Format::Quote, "one\ntwo", 5..5),
            ("one\n> two".into(), 7..7)
        );
        assert_eq!(run(Format::UnorderedList, "", 0..0), ("- ".into(), 2..2));
    }

    #[test]
    fn a_second_press_removes_the_line_prefixes() {
        assert_eq!(run(Format::Quote, "> a\n> b", 0..7).0, "a\nb");
        assert_eq!(run(Format::OrderedList, "1. a\n2. b", 0..9).0, "a\nb");
        assert_eq!(
            run(Format::Quote, "> one\ntwo", 7..7),
            ("> one\n> two".into(), 9..9)
        );
    }

    #[test]
    fn switching_between_list_kinds_replaces_the_prefix() {
        assert_eq!(run(Format::OrderedList, "- a\n- b", 0..7).0, "1. a\n2. b");
        assert_eq!(run(Format::UnorderedList, "1. a", 0..4).0, "- a");
    }

    #[test]
    fn headings_replace_other_levels() {
        assert_eq!(run(Format::Heading(2), "title", 0..5).0, "## title");
        assert_eq!(run(Format::Heading(1), "## title", 0..8).0, "# title");
        assert_eq!(run(Format::Heading(1), "# title", 0..7).0, "title");
        assert_eq!(run(Format::Heading(3), "a\nb", 0..3).0, "### a\n### b");
    }

    #[test]
    fn a_selection_ending_after_a_line_break_leaves_the_next_line_alone() {
        assert_eq!(run(Format::Quote, "a\nb\n", 0..2).0, "> a\nb\n");
    }

    #[test]
    fn code_blocks_fence_the_lines() {
        assert_eq!(
            run(Format::CodeBlock, "a\nb", 0..3),
            ("```\na\nb\n```".into(), 4..7)
        );
        assert_eq!(
            run(Format::CodeBlock, "", 0..0),
            ("```\n\n```".into(), 4..4)
        );
        assert_eq!(run(Format::CodeBlock, "```\na\nb\n```", 0..11).0, "a\nb");
    }

    #[test]
    fn tooltips_name_the_hotkeys_like_the_old_client() {
        assert_eq!(title(Format::Strike), "Strike Through");
        assert_eq!(shortcut(Format::Bold, false), "Ctrl + B");
        assert_eq!(shortcut(Format::Quote, true), "⌘ + '");
        assert_eq!(shortcut(Format::Heading(2), false), "Ctrl + 2");
        assert_eq!(shortcut(Format::Code, false), "Ctrl + [");
    }

    /// Applies "Exit formatting" like the glue does.
    fn leave(value: &str, selection: Range<usize>) -> Option<(String, Range<usize>)> {
        let edit = exit(value, selection)?;
        let mut text = value.to_owned();
        text.replace_range(edit.range.clone(), &edit.text);
        let start = edit.range.start;
        Some((
            text,
            start + edit.selection.start..start + edit.selection.end,
        ))
    }

    #[test]
    fn exit_takes_every_inline_format_at_the_cursor_away() {
        assert_eq!(leave("a **b** c", 4..5), Some(("a b c".into(), 2..3)));
        assert_eq!(leave("a ****", 4..4), Some(("a ".into(), 2..2)));
        // Nested formats all go at once.
        assert_eq!(leave("***~~b~~***", 5..6), Some(("b".into(), 0..1)));
        assert_eq!(leave("x <u>y</u>", 5..6), Some(("x y".into(), 2..3)));
    }

    #[test]
    fn exit_takes_the_line_prefix_away_when_there_is_no_inline_format() {
        assert_eq!(leave("> quote", 4..4), Some(("quote".into(), 2..2)));
        assert_eq!(leave("## title", 8..8), Some(("title".into(), 5..5)));
        assert_eq!(leave("1. a\n2. b\nc", 0..9), Some(("a\nb\nc".into(), 0..3)));
        assert_eq!(leave("x\n- y", 5..5), Some(("x\ny".into(), 3..3)));
    }

    #[test]
    fn exit_takes_the_code_fence_away_around_the_cursor() {
        assert_eq!(
            leave("a\n```\ncode\n```\nb", 8..8),
            Some(("a\ncode\nb".into(), 4..4))
        );
        assert_eq!(leave("```\ncode\n```", 6..6), Some(("code".into(), 2..2)));
        // An opening fence nothing closes.
        assert_eq!(leave("```\ncode", 6..6), Some(("code".into(), 2..2)));
        // Outside the fence there is nothing to leave.
        assert_eq!(leave("```\ncode\n```\nafter", 15..15), None);
    }

    #[test]
    fn exit_without_formatting_changes_nothing() {
        assert_eq!(exit("plain text", 3..3), None);
        assert_eq!(exit("", 0..0), None);
        assert_eq!(exit("äö", 1..1), None);
    }

    #[test]
    fn a_cursor_inside_a_formatted_word_counts_as_formatted() {
        assert_eq!(
            run(Format::Bold, "a **bold** c", 6..6),
            ("a bold c".into(), 4..4)
        );
        assert_eq!(run(Format::Italic, "*it* and *x*", 11..11).0, "*it* and x");
        assert_eq!(run(Format::Underline, "<u>und</u>", 4..5).0, "und");
        // Closed pairs before the cursor are not around it.
        assert_eq!(run(Format::Bold, "**a** b", 7..7).0, "**a** b****");
        // A bold marker is not an italic one.
        assert_eq!(run(Format::Italic, "**bold**", 4..4).0, "**bo**ld**");
        assert_eq!(
            leave("one **two** three", 7..7),
            Some(("one two three".into(), 5..5))
        );
    }

    #[test]
    fn exit_keeps_the_edit_small() {
        let edit = exit("one two **three**", 11..11).expect("bold at the cursor");
        assert!(edit.range.start >= 8, "{edit:?}");
    }

    #[test]
    fn the_heading_button_knows_the_line_level() {
        assert_eq!(heading_level("## title", 3), Some(2));
        assert_eq!(heading_level("a\n# b", 4), Some(1));
        assert_eq!(heading_level("a\n# b", 0), None);
        assert_eq!(heading_level("#nospace", 2), None);
    }

    #[test]
    fn inline_buttons_are_pressed_inside_their_markers() {
        assert!(is_active(Format::Bold, "a **bold** b", 6..6));
        assert!(is_active(Format::Bold, "a **bold** b", 2..10));
        assert!(!is_active(Format::Bold, "a **bold** b", 0..0));
        assert!(is_active(Format::Code, "`x`", 1..1));
        assert!(is_active(Format::Underline, "<u>u</u>", 3..4));
    }

    #[test]
    fn italic_is_not_pressed_inside_bold() {
        assert!(!is_active(Format::Italic, "**bold**", 4..4));
        assert!(is_active(Format::Italic, "*it*", 2..2));
    }

    #[test]
    fn line_buttons_follow_the_cursor_line() {
        assert!(is_active(Format::Quote, "a\n> q", 4..4));
        assert!(!is_active(Format::Quote, "a\n> q", 0..0));
        assert!(is_active(Format::OrderedList, "1. one", 3..3));
        assert!(is_active(Format::UnorderedList, "- one", 2..2));
        assert!(!is_active(Format::OrderedList, "- one", 2..2));
        assert!(is_active(Format::Heading(2), "## h", 3..3));
        assert!(!is_active(Format::Heading(1), "## h", 3..3));
    }

    #[test]
    fn the_code_block_button_is_pressed_inside_a_fence() {
        assert!(is_active(Format::CodeBlock, "```\ncode\n```", 5..5));
        assert!(!is_active(Format::CodeBlock, "text\n```\ncode\n```", 1..1));
    }

    #[test]
    fn a_selection_out_of_range_presses_nothing() {
        assert!(!is_active(Format::Bold, "ab", 1..5));
        assert!(!is_active(Format::Quote, "ä", 1..1));
    }
}
