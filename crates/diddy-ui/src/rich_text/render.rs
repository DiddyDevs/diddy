use std::{cell::RefCell, collections::HashSet, rc::Rc};

use gpui::prelude::*;
use gpui::{
    App, FontStyle, FontWeight, Hsla, InteractiveText, IntoElement, SharedString, StyledText,
    Window, div, px, rgb,
};

use crate::theme::Theme;

use super::parse::{
    Block, Document, InlineRun, LinkTarget, Mention, RunStyle, from_html, from_plain,
};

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
            spoiler_revealed: false,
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
    let callback: Rc<dyn Fn(Mention)> = Rc::new(on_mention);
    let mut root = div().flex().flex_col().gap_1().text_color(theme.foreground);
    for (index, block) in rich_text.document.blocks.iter().enumerate() {
        root = root.child(render_block(
            block,
            index,
            theme,
            callback.clone(),
            rich_text.revealed_spoilers.clone(),
        ));
    }
    root
}

fn render_block(
    block: &Block,
    index: usize,
    theme: &Theme,
    on_mention: Rc<dyn Fn(Mention)>,
    revealed: Rc<RefCell<HashSet<String>>>,
) -> gpui::AnyElement {
    match block {
        Block::Paragraph(runs) => {
            inline_row(runs, index, theme, on_mention, revealed).into_any_element()
        }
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
                .child(inline_row(content, index, theme, on_mention, revealed))
                .into_any_element()
        }
        Block::CodeBlock { language: _, text } => {
            let copied = text.clone();
            let hover = theme.list_hover;
            div()
                .flex()
                .flex_col()
                .my(px(4.))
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
        Block::BlockQuote(blocks) => {
            let mut quoted = div()
                .flex()
                .flex_col()
                .border_l_4()
                .border_color(theme.surface_variant_line)
                .pl(px(8.))
                .italic();
            for (child_index, child) in blocks.iter().enumerate() {
                quoted = quoted.child(render_block(
                    child,
                    index * 100 + child_index,
                    theme,
                    on_mention.clone(),
                    revealed.clone(),
                ));
            }
            quoted.into_any_element()
        }
        Block::List {
            ordered,
            start,
            items,
        } => {
            let mut list = div().flex().flex_col();
            for (item_index, item) in items.iter().enumerate() {
                let marker = if *ordered {
                    format!("{}. ", start + item_index as u64)
                } else {
                    "• ".to_owned()
                };
                list = list.child(
                    div()
                        .flex()
                        .child(StyledText::new(marker))
                        .child(inline_row(
                            item,
                            index * 100 + item_index,
                            theme,
                            on_mention.clone(),
                            revealed.clone(),
                        )),
                );
            }
            list.into_any_element()
        }
        Block::HorizontalRule => div()
            .h(px(1.))
            .w_full()
            .bg(theme.border)
            .my_1()
            .into_any_element(),
        Block::Table(rows) => {
            let mut table = div()
                .flex()
                .flex_col()
                .border_1()
                .border_color(theme.border);
            for (row_index, row) in rows.iter().enumerate() {
                let mut row_el = div().flex();
                for (col_index, cell) in row.iter().enumerate() {
                    row_el = row_el.child(
                        div()
                            .flex_1()
                            .border_r_1()
                            .border_color(theme.border)
                            .px_2()
                            .py_1()
                            .child(inline_row(
                                cell,
                                index * 10000 + row_index * 100 + col_index,
                                theme,
                                on_mention.clone(),
                                revealed.clone(),
                            )),
                    );
                }
                table = table.child(row_el);
            }
            table.into_any_element()
        }
    }
}

fn inline_row(
    runs: &[InlineRun],
    index: usize,
    theme: &Theme,
    on_mention: Rc<dyn Fn(Mention)>,
    revealed: Rc<RefCell<HashSet<String>>>,
) -> gpui::AnyElement {
    let mut row = div().flex().flex_wrap().items_start();
    for (run_index, run) in runs.iter().enumerate() {
        let spoiler_key = format!("{index}-{run_index}");
        let revealed_now = revealed.borrow().contains(&spoiler_key);
        let visible_text = if run.style.spoiler && !revealed_now {
            "████".repeat(run.text.chars().count().max(1))
        } else {
            run.text.clone()
        };
        let range = 0..visible_text.len();
        let highlight = make_highlight(&run.style, theme, run.link.as_ref());
        let mut styled =
            StyledText::new(visible_text.clone()).with_highlights([(range.clone(), highlight)]);
        if run.style.code {
            styled = styled.with_font_family_overrides([(
                0..visible_text.len(),
                SharedString::from(crate::assets::MONO_FONT),
            )]);
        }
        let clickable = run.link.is_some() || run.style.spoiler;
        if clickable {
            let target = run.link.clone();
            let callback = on_mention.clone();
            let run_spoiler_click = run.style.spoiler;
            let spoiler_key_click = spoiler_key.clone();
            let revealed_click = revealed.clone();
            let text = InteractiveText::new(format!("rich-{index}-{run_index}"), styled).on_click(
                vec![range],
                move |_, window: &mut Window, cx: &mut App| {
                    match target.as_ref() {
                        Some(LinkTarget::Url(url))
                            if url.starts_with("https://") || url.starts_with("http://") =>
                        {
                            cx.open_url(url)
                        }
                        Some(LinkTarget::Mention(mention)) => callback(mention.clone()),
                        _ => {}
                    }
                    if run_spoiler_click {
                        revealed_click
                            .borrow_mut()
                            .insert(spoiler_key_click.clone());
                        window.refresh();
                    }
                },
            );
            if matches!(run.link, Some(LinkTarget::Mention(_))) {
                row = row.child(
                    div()
                        .bg(theme.primary.opacity(0.14))
                        .rounded_sm()
                        .px_1()
                        .child(text),
                );
            } else {
                row = row.child(text);
            }
        } else {
            row = row.child(styled);
        }
    }
    row.into_any_element()
}

/// Links stand out in the accent colour and underlined; mentions are only
/// coloured (they get a pill around them).
fn make_highlight(
    style: &RunStyle,
    theme: &Theme,
    link: Option<&LinkTarget>,
) -> gpui::HighlightStyle {
    let linked = link.is_some();
    let underlined = style.underline;
    let foreground = style
        .foreground
        .as_deref()
        .and_then(parse_color)
        .unwrap_or({
            if linked {
                theme.link
            } else if style.muted {
                theme.muted_foreground
            } else {
                theme.foreground
            }
        });
    let background = if style.spoiler {
        Some(if style.foreground.is_some() {
            theme.muted_foreground
        } else {
            theme.border
        })
    } else if style.code {
        // Inline code sits on a grey chip.
        Some(theme.surface_variant_line.opacity(0.45))
    } else {
        style.background.as_deref().and_then(parse_color)
    };
    gpui::HighlightStyle {
        color: Some(foreground),
        background_color: background,
        font_weight: style.bold.then_some(FontWeight::BOLD),
        font_style: style.italic.then_some(FontStyle::Italic),
        underline: underlined.then_some(gpui::UnderlineStyle {
            color: Some(foreground),
            thickness: px(1.),
            wavy: false,
        }),
        strikethrough: style.strike.then_some(gpui::StrikethroughStyle {
            color: Some(foreground),
            thickness: px(1.),
        }),
        ..Default::default()
    }
}

fn parse_color(value: &str) -> Option<Hsla> {
    let raw = value.strip_prefix('#')?;
    let expanded = if raw.len() == 3 {
        raw.chars().flat_map(|c| [c, c]).collect::<String>()
    } else {
        raw.to_owned()
    };
    if expanded.len() != 6 || !expanded.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(&expanded, 16)
        .ok()
        .map(|value| rgb(value).into())
}

#[cfg(test)]
mod tests {
    use super::*;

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
