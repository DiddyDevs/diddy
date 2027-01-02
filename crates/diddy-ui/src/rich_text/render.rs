use std::collections::{HashMap, HashSet};
use std::{
    cell::{Cell, OnceCell, RefCell},
    ops::Range,
    rc::Rc,
};
use web_time::Instant;

use gpui::prelude::*;
use gpui::{
    ElementId, FontWeight, HighlightStyle, IntoElement, SharedString, StyledText, div,
    linear_color_stop, linear_gradient, px,
};

use crate::theme::img;
use diddy_core::visible_text::clean_name;
use diddy_core::{FetchFormat, MediaSourceRef};
use gpui::{ImageSource, ObjectFit};

use crate::components::icon;
use crate::icons::Icon;
use crate::media_cache;
use crate::theme::{Theme, font_size, fs, radius};

use super::code::{self, Token};
use super::code_text::{CodeText, InView, KeptWidth, Shown};
use super::flow::{self, Flow, MentionContext};
use super::inline::{EndRoom, Env, InlineFlow, Palette, Source};
use super::parse::{
    Block, Document, InlineImage, InlineRun, LinkTarget, Mention, RunStyle, from_html, from_plain,
};
use super::selectable::{SelectionHandle, SelectionListener};

/// The note after an edited message's text.
pub const EDITED_NOTE: &str = diddy_i18n::t_mark!(" (edited)");

/// A parsed Matrix message body. Parsing is pure and can be done away from the UI thread.
#[derive(Clone, Debug, Default)]
pub struct RichText {
    /// Shared: a row gets a clone of the whole text for every frame.
    document: Rc<Document>,
    /// [`Self::mentions`], collected once.
    mentions: Rc<OnceCell<Vec<Mention>>>,
    revealed_spoilers: Rc<RefCell<HashSet<String>>>,
    /// The `<details>` the reader opened, or closed if they were open, by scope.
    toggled_details: Rc<RefCell<HashSet<String>>>,
    code: Rc<RefCell<CodeState>>,
    flows: Flows,
    /// Which text of the message can be selected, and where.
    selection: SelectionHandle,
}

/// The flows of paragraphs that only depend on the text, built once and kept by
/// block scope and piece.
#[derive(Clone, Debug, Default)]
struct Flows(Rc<RefCell<HashMap<String, Rc<Flow>>>>);

impl Flows {
    /// What to draw the piece `key`, whose text is `runs`, from.
    fn source(&self, key: &str, runs: &[InlineRun]) -> Source {
        if let Some(flow) = self.0.borrow().get(key) {
            return Source::Fixed(flow.clone());
        }
        if !flow::is_fixed(runs) {
            return Source::Runs(runs.to_vec());
        }
        let flow = Rc::new(flow::build_fixed(runs));
        self.0.borrow_mut().insert(key.to_owned(), flow.clone());
        Source::Fixed(flow)
    }
}

/// What code blocks remember between frames, by block scope.
#[derive(Debug, Default)]
struct CodeState {
    /// When the block's Copy button was pressed.
    copied: HashMap<String, Instant>,
    /// Long blocks the reader expanded.
    expanded: HashSet<String>,
    /// What is worked out once per block.
    blocks: HashMap<String, CodeBlock>,
    /// The blocks being highlighted.
    highlighting: HashSet<String>,
}

/// A code block's text as shown and its highlighting.
#[derive(Clone, Debug)]
struct CodeBlock {
    text: SharedString,
    /// What of the text is laid out while the block is collapsed.
    head: SharedString,
    collapsible: bool,
    lines: Rc<code::Lines>,
    /// How wide all of the text is, once it was shown expanded.
    width: KeptWidth,
    /// `None` until the grammar has run, in the background: reading a grammar
    /// for the first time takes longer than a frame. The code shows in one
    /// colour until then.
    tokens: Option<Rc<code::Tokens>>,
}

impl RichText {
    pub fn from_html(html: &str) -> Self {
        Self::of(from_html(html))
    }
    pub fn from_plain(text: &str) -> Self {
        Self::of(from_plain(text))
    }

    fn of(document: Document) -> Self {
        Self {
            document: Rc::new(document),
            ..Self::default()
        }
    }

    /// The text to change; what was worked out from the old one is dropped.
    fn document_mut(&mut self) -> &mut Document {
        self.mentions = Rc::default();
        self.flows = Flows::default();
        Rc::make_mut(&mut self.document)
    }

    /// The selection of the text, shared by clones.
    pub fn selection(&self) -> &SelectionHandle {
        &self.selection
    }

    /// Whether the reader changed how the text shows: opened a spoiler, details
    /// or a long code block, or selected something.
    pub fn touched(&self) -> bool {
        !self.revealed_spoilers.borrow().is_empty()
            || !self.toggled_details.borrow().is_empty()
            || !self.code.borrow().expanded.is_empty()
            || self.selection.has_selection()
    }

    /// How many emoji the text is, if it is nothing but one to three of them; else 0.
    pub fn lone_emoji(&self) -> usize {
        self.document.lone_emoji
    }

    /// Whether the message ends in a line of text, and not in a list, a code
    /// block, a picture or the like.
    pub fn ends_in_a_line(&self) -> bool {
        match self.document.blocks.last() {
            Some(Block::Paragraph(runs)) => matches!(
                flow::split_pictures(runs).last(),
                Some(flow::Piece::Flow(_))
            ),
            _ => false,
        }
    }

    /// Whether there is nothing to see: no text but spaces and characters that
    /// take no room, no picture and no line.
    pub fn is_blank(&self) -> bool {
        fn text(text: &str) -> bool {
            clean_name(Some(text)).is_none()
        }
        fn runs(runs: &[InlineRun]) -> bool {
            runs.iter()
                .all(|run| run.image.is_none() && text(&run.text))
        }
        fn blank(block: &Block) -> bool {
            match block {
                Block::Paragraph(content) | Block::Heading { content, .. } => runs(content),
                Block::CodeBlock { text: code, .. } => text(code),
                Block::BlockQuote(blocks) => blocks.iter().all(blank),
                Block::List { items, .. } => items.iter().flatten().all(blank),
                Block::Table(rows) => rows.iter().flatten().all(|cell| runs(cell)),
                // Something to open.
                Block::Details { .. } | Block::HorizontalRule => false,
            }
        }
        self.document.blocks.iter().all(blank)
    }

    /// The users and rooms the message mentions, each once, in order.
    pub fn mentions(&self) -> &[Mention] {
        self.mentions.get_or_init(|| self.collect_mentions())
    }

    fn collect_mentions(&self) -> Vec<Mention> {
        fn runs_of<'a>(block: &'a Block, take: &mut impl FnMut(&'a [InlineRun])) {
            match block {
                Block::Paragraph(runs) | Block::Heading { content: runs, .. } => take(runs),
                Block::Table(rows) => rows.iter().flatten().for_each(|cell| take(cell)),
                Block::BlockQuote(blocks) => blocks.iter().for_each(|b| runs_of(b, take)),
                Block::List { items, .. } => items.iter().flatten().for_each(|b| runs_of(b, take)),
                Block::Details {
                    summary, content, ..
                } => {
                    take(summary);
                    content.iter().for_each(|b| runs_of(b, take));
                }
                Block::CodeBlock { .. } | Block::HorizontalRule => {}
            }
        }
        let mut out = Vec::new();
        // Not `out.contains`: one message can name thousands.
        let mut seen = HashSet::new();
        for block in &self.document.blocks {
            runs_of(block, &mut |runs| {
                for run in runs {
                    if let Some(LinkTarget::Mention(mention)) = &run.link
                        && seen.insert(mention)
                    {
                        out.push(mention.clone());
                    }
                }
            });
        }
        out
    }

    /// An emote ("/me waves"): the sender's name in bold before the text, so it
    /// reads "**Ava** waves" with the formatting kept.
    pub fn emote(mut self, name: &str) -> Self {
        let run = InlineRun {
            text: format!("{name} "),
            style: RunStyle {
                bold: true,
                ..RunStyle::default()
            },
            link: None,
            image: None,
        };
        let document = self.document_mut();
        match document.blocks.first_mut() {
            Some(Block::Paragraph(runs)) => runs.insert(0, run),
            _ => document.blocks.insert(0, Block::Paragraph(vec![run])),
        }
        document.lone_emoji = 0;
        self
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
        let blocks = &mut self.document_mut().blocks;
        match blocks.last_mut() {
            Some(Block::Paragraph(runs)) => runs.push(run),
            _ => blocks.push(Block::Paragraph(vec![run])),
        }
        self
    }
}

/// Builds the elements of a parsed message. `mentions` is what is needed to
/// label mentions: who is reading, in which room, and the names of members. A
/// click on one is passed to the caller. A text that ends in a line
/// ([`RichText::ends_in_a_line`]) leaves the room `end` after it.
pub fn rich_text_element(
    rich_text: &RichText,
    theme: &Theme,
    mentions: MentionContext,
    on_mention: impl Fn(Mention, &mut gpui::Window, &mut gpui::App) + 'static,
    end: Option<EndRoom>,
) -> impl IntoElement {
    let ctx = Ctx {
        theme,
        palette: Palette::of(theme),
        env: Env {
            mentions,
            on_mention: Rc::new(on_mention),
            revealed: rich_text.revealed_spoilers.clone(),
            selection: rich_text.selection.clone(),
        },
        toggled_details: rich_text.toggled_details.clone(),
        code: rich_text.code.clone(),
        flows: rich_text.flows.clone(),
        units: Cell::new(0),
        end,
    };
    div()
        .flex()
        .flex_col()
        .child(column(&rich_text.document.blocks, &ctx, &[]))
        .child(SelectionListener::new(rich_text.selection.clone()))
}

/// What every block needs to draw itself.
struct Ctx<'a> {
    theme: &'a Theme,
    palette: Palette,
    env: Env,
    toggled_details: Rc<RefCell<HashSet<String>>>,
    code: Rc<RefCell<CodeState>>,
    flows: Flows,
    /// The text units drawn so far, which numbers the next one in document order.
    units: Cell<usize>,
    /// The room after the last line of the message.
    end: Option<EndRoom>,
}

impl Ctx<'_> {
    fn next_unit(&self) -> usize {
        self.units.replace(self.units.get() + 1)
    }
}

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

/// The space between two items of a list. Items sit right below each other,
/// but a nested list keeps 8 px above and below it (`List` in the previous
/// client's `CustomHtml.css.ts`), so an item that ends or starts with a nested
/// list is set apart from its neighbour. A nested list in the last item gets
/// no space below; the list's own margin follows there.
fn item_gap(previous: &[Block], next: &[Block]) -> f32 {
    let ends_with_list = matches!(previous.last(), Some(Block::List { .. }));
    let starts_with_list = matches!(next.first(), Some(Block::List { .. }));
    if ends_with_list || starts_with_list {
        NESTED_LIST_MARGIN
    } else {
        0.
    }
}

/// The space above and below a nested list (`S200`).
const NESTED_LIST_MARGIN: f32 = 8.;

/// The blocks of a message, or of a quote or list item, one below the other.
fn column(blocks: &[Block], ctx: &Ctx, path: &[usize]) -> gpui::AnyElement {
    let mut root = div().flex().flex_col();
    for (index, block) in blocks.iter().enumerate() {
        let mut here = path.to_vec();
        here.push(index);
        let gap = index
            .checked_sub(1)
            .map_or(0., |before| gap_between(&blocks[before], block));
        let last = path.is_empty() && index + 1 == blocks.len();
        let drawn = match block {
            Block::Paragraph(runs) if last => paragraph(runs, ctx, &here, ctx.end.clone()),
            block => render_block(block, ctx, &here),
        };
        root = root.child(div().when(gap > 0., |el| el.mt(px(gap))).child(drawn));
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
        Block::Paragraph(runs) => paragraph(runs, ctx, path, None),
        Block::Heading { level, content } => {
            let size = match level {
                1 => 24.,
                2 => 21.,
                3 => 18.,
                4 => 16.,
                _ => 14.,
            };
            div()
                .text_size(fs(size))
                .line_height(fs((size * 1.35).max(LINE_HEIGHT)))
                .font_weight(FontWeight::BOLD)
                .child(paragraph(content, ctx, path, None))
                .into_any_element()
        }
        Block::CodeBlock { language, text } => code_block(language.as_deref(), text, ctx, path),
        Block::BlockQuote(blocks) => div()
            .border_l(px(3.))
            .border_color(theme.foreground.opacity(0.22))
            .pl(px(12.))
            .text_color(theme.foreground.opacity(0.78))
            .child(column(blocks, ctx, path))
            .into_any_element(),
        Block::List {
            ordered,
            start,
            items,
        } => {
            let mut list = div().flex().flex_col();
            let gutter = if *ordered {
                number_gutter(*start, items.len())
            } else {
                LIST_INDENT
            };
            for (item_index, item) in items.iter().enumerate() {
                let mut here = path.to_vec();
                here.push(item_index);
                let marker = list_marker(*ordered, *start, item_index, path.len() / 2);
                let gap = item_index
                    .checked_sub(1)
                    .map_or(0., |before| item_gap(&items[before], item));
                list = list.child(
                    div()
                        .when(gap > 0., |el| el.mt(px(gap)))
                        .flex()
                        .items_start()
                        // The marker sits in the indent, so wrapped lines line up with the text.
                        .child(
                            div()
                                .w(fs(gutter))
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
            let columns = rows.iter().map(Vec::len).max().unwrap_or(0);
            // One grid, so that a column is as wide in every row. A column has room for its
            // longest cell, less if all of them do not fit: then the text wraps.
            let mut table = div()
                .grid()
                .grid_cols_max_content(columns.min(u16::MAX as usize) as u16)
                .min_w(fs(table_min_width(rows)))
                .border_1()
                .border_color(theme.border);
            for (row_index, row) in rows.iter().enumerate() {
                // A row with fewer cells must not pull up those of the next one.
                for col_index in 0..columns {
                    let mut here = path.to_vec();
                    here.extend([row_index, col_index]);
                    table = table.child(
                        div()
                            .min_w_0()
                            .when(col_index + 1 < columns, |el| el.border_r_1())
                            .when(row_index + 1 < rows.len(), |el| el.border_b_1())
                            .border_color(theme.border)
                            .px_2()
                            .py_1()
                            .children(
                                row.get(col_index)
                                    .map(|cell| paragraph(cell, ctx, &here, None)),
                            ),
                    );
                }
            }
            let id = scope(path);
            crate::views::phone::scrolls_sideways(
                ElementId::Name(format!("table-sideways-{id}").into()),
                div()
                    .id(ElementId::Name(format!("table-{id}").into()))
                    // As a flex item a small table is not stretched to the width of the message.
                    .flex()
                    .overflow_x_scroll()
                    .child(table),
            )
            .into_any_element()
        }
        Block::Details {
            summary,
            open,
            content,
        } => details(summary, *open, content, ctx, path),
    }
}

/// A line with a chevron, and below it, while it is open, the rest.
fn details(
    summary: &[InlineRun],
    open: bool,
    content: &[Block],
    ctx: &Ctx,
    path: &[usize],
) -> gpui::AnyElement {
    let key = scope(path);
    let open = open != ctx.toggled_details.borrow().contains(&key);
    let inside = |part: usize| [path, &[part]].concat();
    let head = div()
        .id(ElementId::Name(format!("details-{key}").into()))
        .flex()
        .items_start()
        .cursor_pointer()
        .child(
            div()
                .w(fs(LIST_INDENT))
                .h(fs(LINE_HEIGHT))
                .flex_none()
                .flex()
                .items_center()
                .child(icon(
                    if open {
                        Icon::ChevronBottom
                    } else {
                        Icon::ChevronRight
                    },
                    px(14.),
                )),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .font_weight(FontWeight::MEDIUM)
                .child(if summary.is_empty() {
                    diddy_i18n::t!("Details").into_any_element()
                } else {
                    paragraph(summary, ctx, &inside(0), None)
                }),
        );
    let toggled = ctx.toggled_details.clone();
    let selection = ctx.env.selection.clone();
    let head = head.on_click(move |_, window, _| {
        // The end of a drag over the text.
        if selection.has_selection() {
            return;
        }
        let mut toggled = toggled.borrow_mut();
        if !toggled.remove(&key) {
            toggled.insert(key.clone());
        }
        selection.forget_units();
        window.refresh();
    });
    div()
        .flex()
        .flex_col()
        .child(head)
        .when(open, |el| {
            let content = column(content, ctx, &inside(1));
            el.child(div().mt(px(4.)).pl(fs(LIST_INDENT)).child(content))
        })
        .into_any_element()
}

/// Highlights the block `key` in the background and redraws `view` with it.
fn highlight_later(
    state: Rc<RefCell<CodeState>>,
    key: String,
    language: Option<String>,
    view: gpui::EntityId,
    cx: &mut gpui::App,
) {
    let text = {
        let mut state = state.borrow_mut();
        if !state.highlighting.insert(key.clone()) {
            return;
        }
        state.blocks.get(&key).map(|block| block.text.clone())
    };
    let Some(text) = text else { return };
    let tokens = cx.background_executor().spawn(async move {
        let grammars = code::grammars();
        (code::highlight(&text, language.as_deref()), grammars)
    });
    cx.spawn(async move |cx| {
        let (tokens, grammars) = tokens.await;
        {
            let mut state = state.borrow_mut();
            state.highlighting.remove(&key);
            if let Some(block) = state.blocks.get_mut(&key) {
                block.tokens = Some(Rc::new(tokens));
            }
        }
        cx.update(|cx| cx.notify(view));
        // For the next block that scrolls in.
        cx.background_executor().timer(code::KEEP_GRAMMARS).await;
        drop(grammars);
    })
    .detach();
}

fn code_block(language: Option<&str>, text: &str, ctx: &Ctx, path: &[usize]) -> gpui::AnyElement {
    let theme = ctx.theme;
    let key = scope(path);
    let (copied, expanded, block) = {
        let mut state = ctx.code.borrow_mut();
        let copied = code::shows_copied(state.copied.get(&key).copied(), Instant::now());
        let expanded = state.expanded.contains(&key);
        let block = state
            .blocks
            .entry(key.clone())
            .or_insert_with(|| {
                let text = SharedString::from(text.trim_end().to_owned());
                let collapsible = code::is_collapsible(&text);
                let head = code::collapsed_head(&text);
                let head = if collapsible && head.len() < text.len() {
                    SharedString::from(head.to_owned())
                } else {
                    text.clone()
                };
                CodeBlock {
                    collapsible,
                    lines: Rc::new(code::Lines::of(&text)),
                    width: KeptWidth::default(),
                    tokens: (!code::highlights(&text, language)).then(Rc::default),
                    head,
                    text,
                }
            })
            .clone();
        (copied, expanded, block)
    };
    let CodeBlock {
        text: code_text,
        head,
        collapsible,
        lines,
        width,
        tokens,
    } = block;
    let collapsed = collapsible && !expanded;

    let copy = {
        let state = ctx.code.clone();
        let key = key.clone();
        let copied_text = code_text.clone();
        let hover = theme.list_hover;
        let color = if copied {
            theme.success
        } else {
            theme.foreground
        };
        div()
            .id(ElementId::Name(format!("copy-code-{key}").into()))
            .flex()
            .items_center()
            .gap(px(4.))
            .h(fs(28.))
            .px(px(8.))
            .rounded(radius::SMALL)
            .text_size(fs(font_size::CAPTION))
            .font_weight(FontWeight::MEDIUM)
            .text_color(color)
            .cursor_pointer()
            .hover(move |s| s.bg(hover))
            .when(copied, |el| el.child(icon(Icon::Check, px(14.))))
            .child(if copied {
                diddy_i18n::t!("Copied")
            } else {
                diddy_i18n::t!("Copy")
            })
            .on_click(move |_, window, cx| {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(copied_text.to_string()));
                state
                    .borrow_mut()
                    .copied
                    .insert(key.clone(), Instant::now());
                window.refresh();
                // Back to "Copy" once the time is up.
                window
                    .spawn(cx, async move |cx| {
                        cx.background_executor().timer(code::COPIED_FOR).await;
                        cx.update(|window, _| window.refresh()).ok();
                    })
                    .detach();
            })
    };
    let toggle = collapsible.then(|| {
        let state = ctx.code.clone();
        let key = key.clone();
        let hover = theme.list_hover;
        div()
            .id(ElementId::Name(format!("expand-code-{key}").into()))
            .size(px(28.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(radius::SMALL)
            .cursor_pointer()
            .hover(move |s| s.bg(hover))
            .child(icon(
                if expanded {
                    Icon::ChevronTop
                } else {
                    Icon::ChevronBottom
                },
                px(14.),
            ))
            .on_click(move |_, window, _| {
                let mut state = state.borrow_mut();
                if !state.expanded.remove(&key) {
                    state.expanded.insert(key.clone());
                }
                window.refresh();
            })
    });

    // Lines below a collapsed block's edge and those of an expanded one outside
    // the view are neither laid out nor painted. Copying still takes all of them.
    let styled = {
        let styles = code::Token::ALL.map(|token| token_style(token, theme));
        let tokens = tokens.clone();
        move |shown: SharedString, part: Range<usize>| {
            let len = shown.len();
            let highlights: Vec<_> = tokens
                .iter()
                .flat_map(|tokens| code::tokens_within(tokens, part.clone()))
                .map(|(range, token)| (range, styles[token as usize]))
                .collect();
            StyledText::new(shown)
                .with_font_family_overrides(vec![(
                    0..len,
                    SharedString::from(crate::assets::MONO_FONT),
                )])
                .with_highlights(highlights)
        }
    };
    let shown = if collapsible && expanded {
        let text = code_text.clone();
        Shown::InView(InView::new(lines, width, move |part| {
            styled(SharedString::from(text[part.clone()].to_owned()), part)
        }))
    } else {
        // Short, or the lines that fit.
        let len = head.len();
        Shown::Whole(styled(head, 0..len))
    };
    let content = CodeText::new(
        ElementId::Name(format!("code-text-{key}").into()),
        shown,
        code_text,
        ctx.env.selection.clone(),
        ctx.next_unit(),
        theme.selection,
    )
    .on_first_paint(tokens.is_none().then(|| {
        let state = ctx.code.clone();
        let key = key.clone();
        let language = language.map(str::to_owned);
        Box::new(move |window: &mut gpui::Window, cx: &mut gpui::App| {
            highlight_later(state, key, language, window.current_view(), cx)
        }) as super::code_text::OnPaint
    }));

    div()
        .flex()
        .flex_col()
        .max_w(px(640.))
        .overflow_hidden()
        .bg(theme.surface_variant)
        .border_1()
        .border_color(theme.surface_variant_line)
        .rounded(radius::SMALL)
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.))
                .h(fs(34.))
                .pl(px(12.))
                .pr(px(4.))
                .bg(theme.background)
                .border_b_1()
                .border_color(theme.surface_variant_line)
                .text_size(fs(font_size::CAPTION))
                .text_color(theme.muted_foreground)
                .font_weight(FontWeight::SEMIBOLD)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .child(code::label(language)),
                )
                .child(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap(px(4.))
                        .child(copy)
                        .children(toggle),
                ),
        )
        .child(
            div()
                .relative()
                .when(collapsed, |el| {
                    el.max_h(fs(code::COLLAPSED_HEIGHT)).overflow_hidden()
                })
                .child(crate::views::phone::scrolls_sideways(
                    ElementId::Name(format!("code-sideways-{key}").into()),
                    div()
                        .id(ElementId::Name(format!("code-{key}").into()))
                        .overflow_x_scroll()
                        .child(
                            div()
                                .px(px(12.))
                                .py(px(8.))
                                .text_size(fs(13.))
                                .line_height(fs(code::LINE_HEIGHT))
                                .whitespace_nowrap()
                                .child(content),
                        ),
                ))
                .when(collapsed, |el| {
                    let fill = theme.surface_variant;
                    el.child(
                        div()
                            .absolute()
                            .left_0()
                            .right_0()
                            .bottom_0()
                            .h(px(40.))
                            .bg(linear_gradient(
                                180.,
                                linear_color_stop(fill.opacity(0.), 0.),
                                linear_color_stop(fill, 1.),
                            )),
                    )
                }),
        )
        .into_any_element()
}

/// The colour of a kind of token. Comments are also italic.
fn token_style(token: Token, theme: &Theme) -> HighlightStyle {
    let color = match token {
        Token::Comment => theme.muted_foreground,
        Token::Keyword => theme.primary,
        Token::String => theme.success,
        Token::Constant | Token::Attribute => theme.warning,
        Token::Function => theme.link,
        Token::Type => theme.danger,
    };
    HighlightStyle {
        color: Some(color),
        font_style: (token == Token::Comment).then_some(gpui::FontStyle::Italic),
        ..HighlightStyle::default()
    }
}

/// The height of a line of message text.
const LINE_HEIGHT: f32 = 22.;

/// The width of the gutter a list's markers sit in.
const LIST_INDENT: f32 = 24.;

/// The width of the gutter for the numbers of a list, all as wide as the longest.
fn number_gutter(start: u64, items: usize) -> f32 {
    let last = start.saturating_add(items.saturating_sub(1) as u64);
    // The dot and the space before the text.
    (last.to_string().len() as f32 * CHAR_WIDTH + 11.).max(LIST_INDENT)
}

/// About how wide a letter or digit of message text is.
const CHAR_WIDTH: f32 = 9.;

/// No column of a table gets narrower than this for the others, unless what is in it is.
const COLUMN_MIN_WIDTH: f32 = 96.;

/// The width below which a table does not get narrower and is moved sideways instead.
fn table_min_width(rows: &[Vec<Vec<InlineRun>>]) -> f32 {
    let mut columns: Vec<f32> = Vec::new();
    for row in rows {
        columns.resize(columns.len().max(row.len()), 0.);
        for (column, cell) in columns.iter_mut().zip(row) {
            let letters: usize = cell.iter().map(|run| run.text.chars().count()).sum();
            // With the padding and the line beside it.
            let width = (letters as f32 * CHAR_WIDTH + 17.).min(COLUMN_MIN_WIDTH);
            *column = column.max(width);
        }
    }
    columns.iter().sum()
}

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
/// the pictures between. `end` is the room to leave after its last line.
fn paragraph(
    runs: &[InlineRun],
    ctx: &Ctx,
    path: &[usize],
    end: Option<EndRoom>,
) -> gpui::AnyElement {
    let base = scope(path);
    let mut pieces = flow::split_pictures(runs);
    if let [flow::Piece::Flow(only)] = pieces.as_slice() {
        return flow_element(only, ctx, base, 0, end);
    }
    let last = pieces.len().saturating_sub(1);
    let mut column = div().flex().flex_col().items_start();
    for (index, piece) in pieces.drain(..).enumerate() {
        column = column.child(match piece {
            flow::Piece::Flow(part) => {
                let end = end.clone().filter(|_| index == last);
                flow_element(part, ctx, base.clone(), index, end)
            }
            flow::Piece::Picture(run) => picture(run, ctx),
        });
    }
    column.into_any_element()
}

fn flow_element(
    runs: &[InlineRun],
    ctx: &Ctx,
    scope: String,
    piece: usize,
    end: Option<EndRoom>,
) -> gpui::AnyElement {
    // Spoilers are counted per flow; pieces keep their own count.
    let key = format!("{scope}/{piece}");
    let source = ctx.flows.source(&key, runs);
    InlineFlow::new(
        ElementId::Name(format!("rich-{scope}-{piece}").into()),
        key,
        source,
        ctx.palette,
        ctx.env.clone(),
        ctx.next_unit(),
    )
    .ending(end)
    .into_any_element()
}

/// A picture of its own between two flows: its alt text until it can be drawn.
fn picture(run: &InlineRun, ctx: &Ctx) -> gpui::AnyElement {
    match &run.image {
        Some(image) => InlinePicture {
            image: image.clone(),
            alt: run.text.clone(),
            muted: ctx.theme.muted_foreground,
        }
        .into_any_element(),
        None => div().child(run.text.clone()).into_any_element(),
    }
}

/// An `mxc://` picture in a message, at most 296 px wide with rounded corners.
#[derive(IntoElement)]
struct InlinePicture {
    image: InlineImage,
    alt: String,
    muted: gpui::Hsla,
}

impl RenderOnce for InlinePicture {
    fn render(self, window: &mut gpui::Window, cx: &mut gpui::App) -> impl IntoElement {
        let source = MediaSourceRef::Plain(self.image.mxc.clone());
        let (width, height) = flow::picture_size(&self.image);
        // A server-scaled copy, twice the drawn size for sharp HiDPI pictures.
        let side = (flow::PICTURE_MAX_WIDTH * 2.) as u32;
        let format = FetchFormat::Thumbnail {
            width: side,
            height: side,
        };
        match media_cache::text_picture(source, format, Some(window.current_view()), cx) {
            Some(picture) => div()
                .w(px(width))
                .when_some(height, |el, height| el.h(px(height)))
                .rounded(px(8.))
                .overflow_hidden()
                .child(
                    img(ImageSource::from(picture))
                        .w(px(width))
                        .when_some(height, |el, height| el.h(px(height)))
                        .object_fit(ObjectFit::Contain),
                )
                .into_any_element(),
            None => div()
                .text_color(self.muted)
                .child(self.alt)
                .into_any_element(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paragraph_block() -> Block {
        Block::Paragraph(vec![])
    }

    fn nested_list() -> Block {
        Block::List {
            ordered: false,
            start: 1,
            items: vec![vec![paragraph_block()]],
        }
    }

    #[test]
    fn a_message_without_anything_to_see_is_blank() {
        for text in ["", " ", "\n\n", "\u{200B}", "\u{202E} \u{2060}"] {
            assert!(RichText::from_plain(text).is_blank(), "{text:?}");
        }
        for html in [
            "",
            "<p></p><p> </p>",
            "<br><br>",
            "<ul><li></li></ul>",
            "<b> </b>",
        ] {
            assert!(RichText::from_html(html).is_blank(), "{html:?}");
        }
        for html in [
            "a",
            "<hr>",
            "<blockquote>a</blockquote>",
            "<pre><code>a</code></pre>",
        ] {
            assert!(!RichText::from_html(html).is_blank(), "{html:?}");
        }
        assert!(!RichText::from_html("<img src=\"mxc://a.org/b\">").is_blank());
    }

    #[test]
    fn only_a_text_at_the_end_has_a_last_line() {
        for html in ["a", "<ul><li>a</li></ul><p>b</p>", "<h1>a</h1><p>b</p>"] {
            assert!(RichText::from_html(html).ends_in_a_line(), "{html:?}");
        }
        for html in [
            "",
            "a<ul><li>b</li></ul>",
            "<pre><code>a</code></pre>",
            "<blockquote>a</blockquote>",
            "a <img src=\"mxc://a.org/b\">",
        ] {
            assert!(!RichText::from_html(html).ends_in_a_line(), "{html:?}");
        }
        // The note of an edit is such a line, too.
        let list = RichText::from_html("<ul><li>b</li></ul>").with_note(EDITED_NOTE);
        assert!(list.ends_in_a_line());
    }

    #[test]
    fn list_items_touch_unless_a_nested_list_sits_between() {
        let plain = vec![paragraph_block()];
        let with_sublist = vec![paragraph_block(), nested_list()];
        let only_sublist = vec![nested_list()];
        assert_eq!(item_gap(&plain, &plain), 0.);
        // "• one / ◦ sub / • two": 8 px between the sub-list and "two".
        assert_eq!(item_gap(&with_sublist, &plain), 8.);
        // An item that is only a nested list keeps its 8 px above.
        assert_eq!(item_gap(&plain, &only_sublist), 8.);
        // The margins meet and collapse into one.
        assert_eq!(item_gap(&with_sublist, &only_sublist), 8.);
        // A code block at the end of an item is its last child: no margin.
        let code = vec![Block::CodeBlock {
            language: None,
            text: String::new(),
        }];
        assert_eq!(item_gap(&code, &plain), 0.);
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
    fn long_numbers_get_a_wider_gutter() {
        assert_eq!(number_gutter(1, 3), LIST_INDENT);
        // The last one decides.
        assert_eq!(number_gutter(98, 3), number_gutter(100, 1));
        assert!(number_gutter(2026, 1) > number_gutter(100, 1));
        assert!(number_gutter(u64::MAX, 2) > 0.);
    }

    #[test]
    fn a_table_gets_narrower_until_its_columns_are_hard_to_read() {
        let cell = |text: &str| {
            vec![InlineRun {
                text: text.into(),
                style: RunStyle::default(),
                link: None,
                image: None,
            }]
        };
        // Short cells never need more than they have.
        let short = table_min_width(&[vec![cell("a"), cell("b")]]);
        assert_eq!(short, 2. * (CHAR_WIDTH + 17.));
        // A long one may wrap, but keeps a readable width.
        let long = cell("a sentence that wraps");
        assert_eq!(
            table_min_width(&[vec![long.clone()], vec![cell("a"), long]]),
            2. * COLUMN_MIN_WIDTH
        );
        assert_eq!(table_min_width(&[]), 0.);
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
    fn mentions_are_listed_once_from_every_block() {
        let rich = RichText::from_html(
            "<p><a href=\"https://matrix.to/#/@a:x\">A</a> and <a href=\"https://matrix.to/#/@a:x\">A</a></p>\
             <ul><li><a href=\"https://matrix.to/#/%23room:x\">room</a></li></ul>",
        );
        assert_eq!(
            rich.mentions(),
            vec![
                Mention::User("@a:x".into()),
                Mention::Room("#room:x".into())
            ]
        );
    }

    #[test]
    fn thousands_of_mentions_are_collected_quickly() {
        let body: String = (0..30_000).map(|n| format!("@{n}:x ")).collect();
        let rich = RichText::from_plain(&body);
        let started = Instant::now();
        assert_eq!(rich.mentions().len(), 30_000);
        assert!(started.elapsed().as_secs() < 2, "{:?}", started.elapsed());
    }

    #[test]
    fn emotes_lead_with_the_name_in_bold() {
        let rich = RichText::from_html("<em>waves</em> hi").emote("Ava");
        let [Block::Paragraph(runs)] = rich.document.blocks.as_slice() else {
            panic!("expected one paragraph");
        };
        assert_eq!(runs[0].text, "Ava ");
        assert!(runs[0].style.bold);
        assert_eq!(runs[1].text, "waves");
        assert!(runs[1].style.italic);
        assert_eq!(RichText::from_plain("😀").emote("Ava").lone_emoji(), 0);
    }

    #[test]
    fn a_flow_that_only_depends_on_the_text_is_built_once() {
        let rich = RichText::from_plain("see https://a.org");
        let [Block::Paragraph(runs)] = rich.document.blocks.as_slice() else {
            panic!("expected one paragraph");
        };
        let fixed = |rich: &RichText| match rich.flows.source("0/0", runs) {
            Source::Fixed(flow) => flow,
            Source::Runs(_) => panic!("expected a kept flow"),
        };
        let flow = fixed(&rich);
        assert_eq!(flow.text, "see https://a.org");
        assert!(Rc::ptr_eq(&flow, &fixed(&rich.clone())));
        // Not that of the text before a change.
        assert!(rich.clone().emote("Ava").flows.0.borrow().is_empty());
        assert!(Rc::ptr_eq(&flow, &fixed(&rich)));
    }

    #[test]
    fn a_flow_with_names_in_it_is_built_anew() {
        let rich = RichText::from_plain("hi @ava:a.org");
        let [Block::Paragraph(runs)] = rich.document.blocks.as_slice() else {
            panic!("expected one paragraph");
        };
        assert!(matches!(
            rich.flows.source("0/0", runs),
            Source::Runs(all) if all == *runs
        ));
        assert!(rich.flows.0.borrow().is_empty());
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
