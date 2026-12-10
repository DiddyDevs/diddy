//! The composer's formatting toolbar and hotkeys. The composer holds Markdown
//! text, so a format wraps the selection in its markers (or puts a line prefix
//! in front of the selected lines) instead of toggling a rich-text mark like the
//! previous client's editor does. The rules are pure functions on text and
//! selection; the glue at the bottom only applies the result to the input.

use std::ops::Range;

use gpui::prelude::*;
use gpui::{App, Context, FontWeight, KeyBinding, Window, actions, div, px};

use super::Workspace;
use crate::components::{Tooltip, h_flex, icon};
use crate::icons::Icon;
use crate::theme::{ActiveTheme as _, font_size};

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
        return Edit {
            range: selection,
            text: inner.to_owned(),
            selection: 0..inner.len(),
        };
    }
    // The markers stand just around the selection: `**` + `word` + `**`.
    let before = &value[..start];
    let after = &value[end..];
    if before.ends_with(open)
        && after.starts_with(close)
        && !(is_single_star && (before.ends_with("**") || after.starts_with("**")))
    {
        let range = start - open.len()..end + close.len();
        return Edit {
            range,
            text: selected.to_owned(),
            selection: 0..selected.len(),
        };
    }
    let text = format!("{open}{selected}{close}");
    let selection = if selected.is_empty() {
        open.len()..open.len()
    } else {
        open.len()..open.len() + selected.len()
    };
    Edit {
        range: start..end,
        text,
        selection,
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

/// The hotkey of a format, as the previous client's tooltips write it.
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
        Format::Bold => "Bold",
        Format::Italic => "Italic",
        Format::Underline => "Underline",
        Format::Strike => "Strike Through",
        Format::Code => "Inline Code",
        Format::Spoiler => "Spoiler",
        Format::Quote => "Block Quote",
        Format::CodeBlock => "Block Code",
        Format::OrderedList => "Ordered List",
        Format::UnorderedList => "Unordered List",
        Format::Heading(1) => "Heading 1",
        Format::Heading(2) => "Heading 2",
        Format::Heading(_) => "Heading 3",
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

/// The hotkeys of the previous client's editor: Ctrl (⌘ on macOS) with
/// B, I, U, S, [ and H for the inline formats, 7, 8, ' and ; for lists, quote
/// and code block, 1 to 3 for headings.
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
    ]);
}

impl Workspace {
    /// Applies `format` to the selection of the composer.
    pub(super) fn format_selection(
        &mut self,
        format: Format,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use gpui::Focusable as _;
        let (value, selection) = {
            let composer = self.composer.read(cx);
            (composer.value().to_owned(), composer.selection())
        };
        let Some(edit) = apply(format, &value, selection) else {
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
        el
    }

    /// The toolbar inside the composer card: inline formats, then block
    /// formats and headings, like the previous client's.
    pub(super) fn render_format_toolbar(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let theme = cx.theme().clone();
        let hover = theme.list_hover;
        let mac = cfg!(target_os = "macos");
        let separator = || {
            div()
                .w(px(1.))
                .h(px(12.))
                .mx(px(4.))
                .flex_none()
                .bg(theme.foreground.opacity(0.10))
        };
        let button =
            |index: usize, format: Format, cx: &mut Context<Self>| {
                let tip = format!("{}  {}", title(format), shortcut(format, mac));
                div()
                    .id(("format", index))
                    .size(px(32.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(crate::theme::radius::CONTROL)
                    .cursor_pointer()
                    .text_color(theme.foreground.opacity(0.75))
                    .hover(move |el| el.bg(hover))
                    .tooltip(move |_, cx| Tooltip::text(tip.clone(), cx))
                    .child(icon(glyph(format), px(20.)))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.format_selection(format, window, cx)
                    }))
            };
        let inline = [
            Format::Bold,
            Format::Italic,
            Format::Underline,
            Format::Strike,
            Format::Code,
            Format::Spoiler,
        ];
        let block = [
            Format::Quote,
            Format::CodeBlock,
            Format::OrderedList,
            Format::UnorderedList,
            Format::Heading(1),
            Format::Heading(2),
            Format::Heading(3),
        ];
        h_flex()
            .px(px(8.))
            .pb(px(4.))
            .gap(px(2.))
            .text_size(px(font_size::BODY))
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
}
