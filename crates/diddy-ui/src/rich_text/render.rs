use std::{cell::RefCell, collections::HashSet, rc::Rc};

use gpui::prelude::*;
use gpui::{ElementId, FontWeight, Hsla, IntoElement, SharedString, StyledText, div, px};

use crate::theme::Theme;

use super::flow::{self, MentionContext};
use super::inline::{Env, InlineFlow, Palette};
use super::parse::{Block, Document, InlineRun, Mention, RunStyle, from_html, from_plain};

/// The note after an edited message's text.
pub const EDITED_NOTE: &str = " (edited)";

/// A parsed Matrix message body. Parsing is pure and can be done away from the UI thread.
#[derive(Clone, Debug, Default)]
pub struct RichText {
    document: Document,
    revealed_spoilers: Rc<RefCell<HashSet<String>>>,
}

impl RichText {
    pub fn from_html(html: &str) -> Self {
        Self {
            document: from_html(html),
            revealed_spoilers: Rc::default(),
        }
    }
    pub fn from_plain(text: &str) -> Self {
        Self {
            document: from_plain(text),
            revealed_spoilers: Rc::default(),
        }
    }
    pub fn emoji_only(&self) -> bool {
        self.document.emoji_only
    }

    /// Appends a muted `note` to the last paragraph, so it sits on the text's
    /// last line. Without a paragraph to end on, the note becomes one.
    pub fn with_note(mut self, note: &str) -> Self {
        let run = InlineRun {
            text: note.to_owned(),
            style: RunStyle {
                muted: true,
                ..RunStyle::default()
            },
            link: None,
            image: None,
        };
        match self.document.blocks.last_mut() {
            Some(Block::Paragraph(runs)) => runs.push(run),
            _ => self.document.blocks.push(Block::Paragraph(vec![run])),
        }
        self
    }
}

/// Plain `text` followed by a muted `note` in one text run, so the note sits on
/// the text's last line.
pub fn text_with_note(text: &str, note: &str, muted: Hsla) -> gpui::AnyElement {
    let start = text.len();
    StyledText::new(format!("{text}{note}"))
        .with_highlights([(
            start..start + note.len(),
            gpui::HighlightStyle {
                color: Some(muted),
                ..Default::default()
            },
        )])
        .into_any_element()
}

/// Build GPUI elements from a parsed message. Mention targets are passed to the caller.
pub fn rich_text_element(
    rich_text: &RichText,
    theme: &Theme,
    on_mention: impl Fn(Mention) + 'static,
) -> impl IntoElement {
    rich_text_element_in(rich_text, theme, MentionContext::default(), on_mention)
}

/// Like [`rich_text_element`], with what is needed to label mentions: who is
/// reading, in which room, and the names of members.
pub fn rich_text_element_in(
    rich_text: &RichText,
    theme: &Theme,
    mentions: MentionContext,
    on_mention: impl Fn(Mention) + 'static,
) -> impl IntoElement {
    let ctx = Ctx {
        theme,
        palette: Palette::of(theme),
        env: Env {
            mentions,
            on_mention: Rc::new(on_mention),
            revealed: rich_text.revealed_spoilers.clone(),
        },
    };
    column(&rich_text.document.blocks, &ctx, &[])
}

/// What every block needs to draw itself.
struct Ctx<'a> {
    theme: &'a Theme,
    palette: Palette,
    env: Env,
}

/// The space the previous client puts above and below a block (`MarginSpaced`):
/// 8 px, headings 16 px above.
fn margins(block: &Block) -> (f32, f32) {
    match block {
        Block::Heading { .. } => (16., 8.),
        _ => (8., 8.),
    }
}

/// The space between two blocks: the larger of the margins that meet, like
/// collapsing margins in the browser. The first and last block have none.
fn gap_between(previous: &Block, next: &Block) -> f32 {
    margins(previous).1.max(margins(next).0)
}

/// The blocks of a message, or of a quote or list item, one below the other.
fn column(blocks: &[Block], ctx: &Ctx, path: &[usize]) -> gpui::AnyElement {
    let mut root = div().flex().flex_col();
    for (index, block) in blocks.iter().enumerate() {
        let mut here = path.to_vec();
        here.push(index);
        let gap = index
            .checked_sub(1)
            .map_or(0., |before| gap_between(&blocks[before], block));
        root = root.child(
            div()
                .when(gap > 0., |el| el.mt(px(gap)))
                .child(render_block(block, ctx, &here)),
        );
    }
    root.into_any_element()
}

/// Names a block by where it sits in the message: `2-0` is the first block of the
/// third block's content. Keys element ids and the state of spoilers and code blocks.
fn scope(path: &[usize]) -> String {
    path.iter()
        .map(usize::to_string)
        .collect::<Vec<_>>()
        .join("-")
}

fn render_block(block: &Block, ctx: &Ctx, path: &[usize]) -> gpui::AnyElement {
    let theme = ctx.theme;
    match block {
        Block::Paragraph(runs) => paragraph(runs, ctx, path),
        Block::Heading { level, content } => {
            let size = match level {
                1 => 24.,
                2 => 21.,
                3 => 18.,
                4 => 16.,
                _ => 14.,
            };
            div()
                .text_size(px(size))
                .font_weight(FontWeight::BOLD)
                .child(paragraph(content, ctx, path))
                .into_any_element()
        }
        Block::CodeBlock { language: _, text } => {
            let copied = text.clone();
            let hover = theme.list_hover;
            let index = path.last().copied().unwrap_or_default();
            div()
                .flex()
                .flex_col()
                .max_w(px(640.))
                .overflow_hidden()
                .bg(theme.surface_variant)
                .border_1()
                .border_color(theme.surface_variant_line)
                .rounded(px(8.))
                // Header: "Code" and a copy button, like the previous client.
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .h(px(40.))
                        .pl(px(12.))
                        .pr(px(8.))
                        .bg(theme.background)
                        .border_b_1()
                        .border_color(theme.surface_variant_line)
                        .text_size(px(13.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("Code")
                        .child(
                            div()
                                .id(("copy-code", index))
                                .px(px(8.))
                                .h(px(28.))
                                .flex()
                                .items_center()
                                .rounded(px(8.))
                                .cursor_pointer()
                                .hover(move |s| s.bg(hover))
                                .on_click(move |_, _, cx| {
                                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                        copied.clone(),
                                    ))
                                })
                                .child("Copy"),
                        ),
                )
                .child(div().p(px(8.)).text_size(px(13.)).child(
                    StyledText::new(text.trim_end().to_owned()).with_font_family_overrides(vec![(
                        0..text.trim_end().len(),
                        SharedString::from(crate::assets::MONO_FONT),
                    )]),
                ))
                .into_any_element()
        }
        Block::BlockQuote(blocks) => div()
            .border_l_4()
            .border_color(theme.surface_variant_line)
            .pl(px(8.))
            .italic()
            .child(column(blocks, ctx, path))
            .into_any_element(),
        Block::List {
            ordered,
            start,
            items,
        } => {
            let mut list = div().flex().flex_col();
            for (item_index, item) in items.iter().enumerate() {
                let mut here = path.to_vec();
                here.push(item_index);
                let marker = list_marker(*ordered, *start, item_index, path.len() / 2);
                list = list.child(
                    div()
                        .flex()
                        .items_start()
                        // The marker sits in the indent, so wrapped lines line up with the text.
                        .child(
                            div()
                                .w(px(LIST_INDENT))
                                .flex_none()
                                .flex()
                                .justify_end()
                                .pr(px(6.))
                                .child(marker),
                        )
                        .child(div().flex_1().min_w_0().child(column(item, ctx, &here))),
                );
            }
            list.into_any_element()
        }
        Block::HorizontalRule => div().h(px(1.)).w_full().bg(theme.border).into_any_element(),
        Block::Table(rows) => {
            let mut table = div()
                .flex()
                .flex_col()
                .border_1()
                .border_color(theme.border);
            for (row_index, row) in rows.iter().enumerate() {
                let mut row_el = div().flex();
                for (col_index, cell) in row.iter().enumerate() {
                    let mut here = path.to_vec();
                    here.extend([row_index, col_index]);
                    row_el = row_el.child(
                        div()
                            .flex_1()
                            .border_r_1()
                            .border_color(theme.border)
                            .px_2()
                            .py_1()
                            .child(paragraph(cell, ctx, &here)),
                    );
                }
                table = table.child(row_el);
            }
            table.into_any_element()
        }
    }
}

/// The width of the gutter a list's markers sit in (`S600`).
const LIST_INDENT: f32 = 24.;

/// The marker of a list item: a bullet that changes with the nesting depth, or
/// the item's number.
fn list_marker(ordered: bool, start: u64, index: usize, depth: usize) -> String {
    if ordered {
        format!("{}.", start.saturating_add(index as u64))
    } else {
        ["•", "◦", "▪"][depth.min(2)].to_owned()
    }
}

/// A paragraph: text, links, code, mentions and custom emoji as one flow, and
/// the pictures between.
fn paragraph(runs: &[InlineRun], ctx: &Ctx, path: &[usize]) -> gpui::AnyElement {
    let base = scope(path);
    let mut pieces = flow::split_pictures(runs);
    if let [flow::Piece::Flow(only)] = pieces.as_slice() {
        return flow_element(only, ctx, base, 0);
    }
    let mut column = div().flex().flex_col().items_start();
    for (index, piece) in pieces.drain(..).enumerate() {
        column = column.child(match piece {
            flow::Piece::Flow(part) => flow_element(part, ctx, base.clone(), index),
            flow::Piece::Picture(run) => picture(run, ctx),
        });
    }
    column.into_any_element()
}

fn flow_element(runs: &[InlineRun], ctx: &Ctx, scope: String, piece: usize) -> gpui::AnyElement {
    InlineFlow::new(
        ElementId::Name(format!("rich-{scope}-{piece}").into()),
        // Spoilers are counted per flow; pieces keep their own count.
        format!("{scope}/{piece}"),
        runs.to_vec(),
        ctx.palette,
        ctx.env.clone(),
    )
    .into_any_element()
}

/// A picture of its own between two flows: its alt text until it can be drawn.
fn picture(run: &InlineRun, ctx: &Ctx) -> gpui::AnyElement {
    div()
        .text_color(ctx.theme.muted_foreground)
        .child(run.text.clone())
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paragraph_block() -> Block {
        Block::Paragraph(vec![])
    }

    #[test]
    fn blocks_are_spaced_like_the_previous_client() {
        let heading = Block::Heading {
            level: 2,
            content: vec![],
        };
        // Margins that meet collapse into the larger one.
        assert_eq!(gap_between(&paragraph_block(), &paragraph_block()), 8.);
        assert_eq!(gap_between(&paragraph_block(), &heading), 16.);
        assert_eq!(gap_between(&heading, &paragraph_block()), 8.);
        assert_eq!(gap_between(&Block::HorizontalRule, &heading), 16.);
    }

    #[test]
    fn list_markers_follow_the_kind_and_depth() {
        assert_eq!(list_marker(false, 1, 0, 0), "•");
        assert_eq!(list_marker(false, 1, 3, 1), "◦");
        assert_eq!(list_marker(false, 1, 0, 2), "▪");
        assert_eq!(list_marker(false, 1, 0, 9), "▪");
        assert_eq!(list_marker(true, 1, 0, 0), "1.");
        assert_eq!(list_marker(true, 4, 2, 1), "6.");
    }

    #[test]
    fn scopes_name_blocks_by_their_place() {
        assert_eq!(scope(&[2]), "2");
        assert_eq!(scope(&[2, 0, 1]), "2-0-1");
    }

    #[test]
    fn note_joins_the_last_paragraph() {
        let rich = RichText::from_plain("see you").with_note(EDITED_NOTE);
        let [Block::Paragraph(runs)] = rich.document.blocks.as_slice() else {
            panic!("expected one paragraph");
        };
        let note = runs.last().expect("a note run");
        assert_eq!(note.text, EDITED_NOTE);
        assert!(note.style.muted);
        assert_eq!(runs[0].text, "see you");
        assert!(!runs[0].style.muted);
    }

    #[test]
    fn note_without_text_becomes_its_own_paragraph() {
        let rich = RichText::from_plain("").with_note(EDITED_NOTE);
        let [Block::Paragraph(runs)] = rich.document.blocks.as_slice() else {
            panic!("expected one paragraph");
        };
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].text, EDITED_NOTE);
    }
}
