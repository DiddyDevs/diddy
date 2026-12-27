use std::{borrow::Cow, ops::Range};

pub use diddy_core::MatrixLink as Mention;
use diddy_core::{leading_matrix_id, parse_matrix_link};
use ruma_html::{Html, NodeData, NodeRef, SanitizerConfig};
use unicode_segmentation::UnicodeSegmentation;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RunStyle {
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
    pub code: bool,
    pub spoiler: bool,
    /// Set by the UI for notes such as "(edited)"; never by the HTML parser.
    pub muted: bool,
    pub foreground: Option<String>,
    pub background: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LinkTarget {
    Url(String),
    Mention(Mention),
}

/// An `<img>` with an `mxc://` source.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InlineImage {
    pub mxc: String,
    /// `data-mx-emoticon`: a custom emoji, drawn at text height.
    pub emoticon: bool,
    /// The sender's `width` and `height` attributes, in pixels.
    pub size: Option<(u32, u32)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InlineRun {
    /// The text of the run; the alt text of an image, shown while it loads or when it fails.
    pub text: String,
    pub style: RunStyle,
    pub link: Option<LinkTarget>,
    pub image: Option<InlineImage>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Block {
    Paragraph(Vec<InlineRun>),
    Heading {
        level: u8,
        content: Vec<InlineRun>,
    },
    CodeBlock {
        language: Option<String>,
        text: String,
    },
    BlockQuote(Vec<Block>),
    List {
        ordered: bool,
        start: u64,
        /// The blocks of each item; nested lists are blocks of their item.
        items: Vec<Vec<Block>>,
    },
    HorizontalRule,
    Table(Vec<Vec<Vec<InlineRun>>>),
    /// `<details>`: a line that opens and closes the rest.
    Details {
        /// Empty if the sender gave none.
        summary: Vec<InlineRun>,
        /// Whether it is open until the reader closes it.
        open: bool,
        content: Vec<Block>,
    },
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Document {
    pub blocks: Vec<Block>,
    /// How many emoji the text consists of, if it is nothing but a few of them.
    pub lone_emoji: usize,
}

/// Raised or lowered text, written with the letters Unicode has for it: a run of
/// text has one size and one baseline.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Script {
    Super,
    Sub,
}

impl Script {
    /// `None` if one of the letters has no such form.
    fn write(self, text: &str) -> Option<String> {
        const SUPER: (&str, &str) = (
            "0123456789+-−=()abcdefghijklmnoprstuvwxyzABDEGHIJKLMNOPRTUVW",
            "⁰¹²³⁴⁵⁶⁷⁸⁹⁺⁻⁻⁼⁽⁾ᵃᵇᶜᵈᵉᶠᵍʰⁱʲᵏˡᵐⁿᵒᵖʳˢᵗᵘᵛʷˣʸᶻᴬᴮᴰᴱᴳᴴᴵᴶᴷᴸᴹᴺᴼᴾᴿᵀᵁⱽᵂ",
        );
        const SUB: (&str, &str) = (
            "0123456789+-−=()aehijklmnoprstuvx",
            "₀₁₂₃₄₅₆₇₈₉₊₋₋₌₍₎ₐₑₕᵢⱼₖₗₘₙₒₚᵣₛₜᵤᵥₓ",
        );
        let (plain, small) = match self {
            Self::Super => SUPER,
            Self::Sub => SUB,
        };
        text.chars()
            .map(|ch| match ch {
                // A footnote: [1].
                ' ' | '[' | ']' | '.' | ',' => Some(ch),
                _ => {
                    let at = plain.chars().position(|known| known == ch)?;
                    small.chars().nth(at)
                }
            })
            .collect()
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct Inherited {
    style: StyleFlags,
}

#[derive(Clone, Copy, Debug, Default)]
struct StyleFlags {
    bold: bool,
    italic: bool,
    underline: bool,
    strike: bool,
    code: bool,
    spoiler: bool,
    script: Option<Script>,
}

impl Inherited {
    fn run_style(self, color: Option<String>, background: Option<String>) -> RunStyle {
        RunStyle {
            bold: self.style.bold,
            italic: self.style.italic,
            underline: self.style.underline,
            strike: self.style.strike,
            code: self.style.code,
            spoiler: self.style.spoiler,
            muted: false,
            foreground: color,
            background,
        }
    }
}

/// How deeply elements may be nested in a message: what the Matrix spec suggests
/// and the SDK's sanitizer keeps. Everything that reads the tree and its blocks
/// may recurse because of it.
const MAX_NESTING: u32 = 100;

/// The blocks of sanitized message HTML. Being sanitized does not bound what a
/// parser makes of it: without the `<button>` that kept a paragraph open, every
/// block after it may open the same formatting tags again. So this parses with
/// the same bounded parser as the sanitizer (vendor/ruma-html).
pub fn from_html(html: &str) -> Document {
    let html = Html::parse(html);
    html.sanitize_with(&SanitizerConfig::new().max_depth(MAX_NESTING));
    let mut blocks = Vec::new();
    parse_block_children(html.children(), &mut blocks);
    trim_block_edges(&mut blocks);
    let lone_emoji = lone_emoji(&blocks_text(&blocks));
    Document { blocks, lone_emoji }
}

pub fn from_plain(text: &str) -> Document {
    let runs = linkify(&compact_plain_lines(text), Inherited::default());
    let lone_emoji = lone_emoji(text);
    Document {
        blocks: if text.is_empty() {
            Vec::new()
        } else {
            vec![Block::Paragraph(runs)]
        },
        lone_emoji,
    }
}

/// Keep one empty line between lines of chat text.
fn compact_plain_lines(text: &str) -> Cow<'_, str> {
    if !text.contains('\n') {
        return Cow::Borrowed(text);
    }

    let mut compact = String::with_capacity(text.len());
    let mut previous_blank = false;
    for line in text.split_inclusive('\n') {
        let blank = line.trim_matches([' ', '\t', '\r', '\n']).is_empty();
        if !blank {
            if let Some(line) = line.strip_suffix("\r\n") {
                compact.push_str(line);
                compact.push('\n');
            } else {
                compact.push_str(line);
            }
        } else if !previous_blank && line.ends_with('\n') {
            compact.push('\n');
        }
        previous_blank = blank;
    }
    Cow::Owned(compact)
}

fn attr(node: &NodeRef, name: &str) -> Option<String> {
    node.as_element()?
        .attrs
        .borrow()
        .iter()
        .find(|a| a.name.local.as_ref().eq_ignore_ascii_case(name))
        .map(|a| a.value.to_string())
}

fn tag(node: &NodeRef) -> Option<String> {
    let element = node.as_element()?;
    Some(element.name.local.to_string().to_ascii_lowercase())
}

/// Elements that start a block of their own; everything else is inline.
fn is_block_tag(tag: &str) -> bool {
    matches!(
        tag,
        "p" | "pre"
            | "blockquote"
            | "ul"
            | "ol"
            | "hr"
            | "table"
            | "div"
            | "details"
            | "html"
            | "body"
    ) || (tag.len() == 2 && tag.starts_with('h') && tag.as_bytes()[1].is_ascii_digit())
}

/// Ends the paragraph made of the inline nodes seen so far.
fn flush_inlines(inline: &mut Vec<InlineRun>, out: &mut Vec<Block>) {
    let runs = normalize_html_inlines(std::mem::take(inline));
    if runs.iter().any(|run| !run.text.trim().is_empty()) {
        out.push(Block::Paragraph(runs));
    }
}

fn parse_block_children(children: impl Iterator<Item = NodeRef>, out: &mut Vec<Block>) {
    // Consecutive inline nodes (text, `<strong>`, `<a>`, …) outside any block
    // are one paragraph. That is what a Markdown message without `<p>` looks
    // like, e.g. `<strong>bold</strong> <em>italic</em>`.
    let mut inline = Vec::new();
    for child in children {
        let child = &child;
        let name = tag(child);
        match name.as_deref() {
            Some("script" | "style" | "iframe" | "object" | "svg" | "math" | "mx-reply") => {
                continue;
            }
            Some(name) if is_block_tag(name) => {}
            _ => {
                parse_inline_node(child, Inherited::default(), None, None, &mut inline);
                continue;
            }
        }
        flush_inlines(&mut inline, out);
        match name.as_deref() {
            Some("p") => out.push(Block::Paragraph(parse_inlines(child, Inherited::default()))),
            Some(h) if h.len() == 2 && h.starts_with('h') && h.as_bytes()[1].is_ascii_digit() => {
                out.push(Block::Heading {
                    level: h[1..].parse().unwrap_or(1),
                    content: parse_inlines(child, Inherited::default()),
                });
            }
            Some("pre") => {
                let class = find_code_class(child);
                out.push(Block::CodeBlock {
                    language: class,
                    text: text_content(child),
                });
            }
            Some("blockquote") => {
                let mut nested = Vec::new();
                parse_block_children(child.children(), &mut nested);
                if nested.is_empty() {
                    nested.push(Block::Paragraph(parse_inlines(child, Inherited::default())));
                }
                out.push(Block::BlockQuote(nested));
            }
            Some("ul" | "ol") => out.push(parse_list(child)),
            Some("hr") => out.push(Block::HorizontalRule),
            Some("table") => {
                for caption in child.children().filter(|c| is(c, "caption")) {
                    let caption = parse_inlines(&caption, Inherited::default());
                    out.push(Block::Paragraph(caption));
                }
                out.push(parse_table(child));
            }
            Some("details") => out.push(parse_details(child)),
            Some("div" | "html" | "body") => parse_block_children(child.children(), out),
            _ => {}
        }
    }
    flush_inlines(&mut inline, out);
}

fn is(node: &NodeRef, name: &str) -> bool {
    tag(node).as_deref() == Some(name)
}

fn parse_details(node: &NodeRef) -> Block {
    let summary = node.children().find(|child| is(child, "summary"));
    let mut content = Vec::new();
    let rest = node.children().filter(|child| !is(child, "summary"));
    parse_block_children(rest, &mut content);
    Block::Details {
        summary: summary
            .map(|summary| parse_inlines(&summary, Inherited::default()))
            .unwrap_or_default(),
        open: attr(node, "open").is_some(),
        content,
    }
}

fn parse_list(node: &NodeRef) -> Block {
    let ordered = tag(node).as_deref() == Some("ol");
    let start = attr(node, "start")
        .and_then(|v| v.parse().ok())
        .unwrap_or(1);
    let items = node
        .children()
        .filter(|n| tag(n).as_deref() == Some("li"))
        .map(|item| parse_list_item(&item))
        .collect();
    Block::List {
        ordered,
        start,
        items,
    }
}

/// The blocks of a list item: its text, then any nested lists.
fn parse_list_item(node: &NodeRef) -> Vec<Block> {
    let mut blocks = Vec::new();
    parse_block_children(node.children(), &mut blocks);
    blocks
}

fn parse_table(node: &NodeRef) -> Block {
    fn rows(node: &NodeRef, result: &mut Vec<Vec<Vec<InlineRun>>>) {
        for child in node.children() {
            match tag(&child).as_deref() {
                Some("tr") => result.push(
                    child
                        .children()
                        .filter(|c| matches!(tag(c).as_deref(), Some("td" | "th")))
                        .map(|c| {
                            let mut inherited = Inherited::default();
                            inherited.style.bold = is(&c, "th");
                            parse_inlines(&c, inherited)
                        })
                        .collect(),
                ),
                Some("thead" | "tbody" | "tfoot") => rows(&child, result),
                _ => {}
            }
        }
    }
    let mut result = Vec::new();
    rows(node, &mut result);
    Block::Table(result)
}

fn find_code_class(node: &NodeRef) -> Option<String> {
    if tag(node).as_deref() == Some("code")
        && let Some(class) = attr(node, "class")
    {
        return class.split_whitespace().find_map(|part| {
            part.strip_prefix("language-")
                .filter(|lang| !lang.is_empty())
                .map(str::to_owned)
        });
    }
    node.children().find_map(|child| find_code_class(&child))
}

fn parse_inlines(node: &NodeRef, inherited: Inherited) -> Vec<InlineRun> {
    let mut runs = Vec::new();
    parse_inline_node(node, inherited, None, None, &mut runs);
    normalize_html_inlines(runs)
}

/// Collapse spaces across markup boundaries. Only `<br>` produces a line break,
/// and two breaks in a row are enough to leave an empty line.
fn normalize_html_inlines(runs: Vec<InlineRun>) -> Vec<InlineRun> {
    let mut normalized = Vec::with_capacity(runs.len());
    let mut after_space = true;
    let mut breaks = 0;
    for mut run in runs {
        if run.image.is_some() {
            after_space = false;
            breaks = 0;
        } else if run.text == "\n" {
            if breaks == 2 {
                continue;
            }
            trim_line_end(&mut normalized);
            after_space = true;
            breaks += 1;
        } else {
            run.text.retain(|ch| {
                let space = ch == ' ';
                let keep = !space || !after_space;
                after_space = space;
                keep
            });
            if run.text.is_empty() {
                continue;
            }
            breaks = 0;
        }
        normalized.push(run);
    }
    trim_line_end(&mut normalized);
    normalized
}

fn trim_line_end(runs: &mut Vec<InlineRun>) {
    if let Some(last) = runs.last_mut()
        && last.image.is_none()
        && last.text.ends_with(' ')
    {
        last.text.pop();
        if last.text.is_empty() {
            runs.pop();
        }
    }
}

fn parse_inline_node(
    node: &NodeRef,
    mut inherited: Inherited,
    color: Option<String>,
    background: Option<String>,
    out: &mut Vec<InlineRun>,
) {
    match node.data() {
        NodeData::Text(contents) => {
            let mut text = contents.borrow().replace(['\t', '\n', '\r', '\x0c'], " ");
            if let Some(script) = inherited.style.script {
                text = script.write(&text).unwrap_or(text);
            }
            out.extend(inherited_with_colors(inherited, color, background).runs(&text));
        }
        NodeData::Element(_) => {
            let t = tag(node).unwrap_or_default();
            if matches!(
                t.as_str(),
                "script" | "style" | "iframe" | "object" | "svg" | "math" | "mx-reply"
            ) {
                return;
            }
            let mut fg = color;
            let mut bg = background;
            match t.as_str() {
                "b" | "strong" => inherited.style.bold = true,
                "i" | "em" => inherited.style.italic = true,
                "u" => inherited.style.underline = true,
                "del" | "s" => inherited.style.strike = true,
                "code" | "pre" => inherited.style.code = true,
                "span" if attr(node, "data-mx-spoiler").is_some() => {
                    inherited.style.spoiler = true;
                }
                _ => {}
            }
            if t == "font" {
                fg = attr(node, "data-mx-color")
                    .filter(|v| valid_color(v))
                    .or(fg);
                bg = attr(node, "data-mx-bg-color")
                    .filter(|v| valid_color(v))
                    .or(bg);
            }
            if t == "span" {
                fg = attr(node, "data-mx-color")
                    .filter(|v| valid_color(v))
                    .or(fg);
                bg = attr(node, "data-mx-bg-color")
                    .filter(|v| valid_color(v))
                    .or(bg);
            }
            if t == "br" {
                out.push(InlineRun {
                    text: "\n".into(),
                    style: inherited.run_style(fg, bg),
                    link: None,
                    image: None,
                });
                return;
            }
            if t == "img" {
                if let Some(src) = attr(node, "src").filter(|s| s.starts_with("mxc://")) {
                    let alt = attr(node, "alt")
                        .filter(|a| !a.is_empty())
                        .or_else(|| attr(node, "title").filter(|a| !a.is_empty()))
                        .unwrap_or_else(|| "[image]".into());
                    let dimension = |name: &str| {
                        attr(node, name)
                            .and_then(|value| value.trim().parse::<u32>().ok())
                            .filter(|value| *value > 0)
                    };
                    out.push(InlineRun {
                        text: alt,
                        style: inherited.run_style(fg, bg),
                        link: None,
                        image: Some(InlineImage {
                            mxc: src,
                            emoticon: attr(node, "data-mx-emoticon").is_some(),
                            size: dimension("width").zip(dimension("height")),
                        }),
                    });
                }
                return;
            }
            let link = if t == "a" {
                attr(node, "href").and_then(|href| safe_link(&href))
            } else {
                None
            };
            let script = match t.as_str() {
                "sup" => Some(Script::Super),
                "sub" => Some(Script::Sub),
                _ => None,
            };
            // Without raised or lowered letters for all of it, as in plain text: x^(q).
            let spelled = script.filter(|script| script.write(&text_content(node)).is_none());
            if spelled.is_none() {
                inherited.style.script = script.or(inherited.style.script);
            }
            let mark = |text: &str| InlineRun {
                text: text.to_owned(),
                style: inherited.run_style(fg.clone(), bg.clone()),
                link: None,
                image: None,
            };
            if let Some(script) = spelled {
                out.push(mark(if script == Script::Super { "^(" } else { "_(" }));
            }
            for child in node.children() {
                let before = out.len();
                parse_inline_node(&child, inherited, fg.clone(), bg.clone(), out);
                if let Some(target) = link.as_ref() {
                    for run in &mut out[before..] {
                        if run.link.is_none() {
                            run.link = Some(target.clone());
                        }
                    }
                }
            }
            if spelled.is_some() {
                out.push(mark(")"));
            }
        }
        _ => {}
    }
}

fn inherited_with_colors(i: Inherited, fg: Option<String>, bg: Option<String>) -> InheritedColors {
    InheritedColors {
        inherited: i,
        fg,
        bg,
    }
}
struct InheritedColors {
    inherited: Inherited,
    fg: Option<String>,
    bg: Option<String>,
}
impl InheritedColors {
    fn runs(self, text: &str) -> Vec<InlineRun> {
        linkify(text, self.inherited)
            .into_iter()
            .map(|mut r| {
                r.style.foreground = self.fg.clone();
                r.style.background = self.bg.clone();
                r
            })
            .collect()
    }
}

fn valid_color(s: &str) -> bool {
    let Some(hex) = s.strip_prefix('#') else {
        return false;
    };
    matches!(hex.len(), 3 | 6 | 8) && hex.chars().all(|c| c.is_ascii_hexdigit())
}

/// Longer than any link worth having; above it there is no link. It bounds what
/// trimming a token costs, and a target is copied to every run of its `<a>`.
const MAX_LINK_LEN: usize = 2048;

fn safe_link(s: &str) -> Option<LinkTarget> {
    if s.len() > MAX_LINK_LEN {
        return None;
    }
    if let Some(mention) = parse_matrix_link(s) {
        return Some(LinkTarget::Mention(mention));
    }
    let lower = s.to_ascii_lowercase();
    if lower.starts_with("https://") || lower.starts_with("http://") {
        Some(LinkTarget::Url(s.to_owned()))
    } else {
        None
    }
}

fn mention_of(id: &str) -> Mention {
    if id.starts_with('@') {
        Mention::User(id.to_owned())
    } else {
        Mention::Room(id.into())
    }
}

fn linkify(text: &str, inherited: Inherited) -> Vec<InlineRun> {
    let mut runs = Vec::new();
    let mut cursor = 0;
    for (range, target) in detect_links(text) {
        if range.start > cursor {
            runs.push(run(&text[cursor..range.start], inherited));
        }
        runs.push(InlineRun {
            text: text[range.clone()].to_owned(),
            style: inherited.run_style(None, None),
            link: Some(target),
            image: None,
        });
        cursor = range.end;
    }
    if cursor < text.len() {
        runs.push(run(&text[cursor..], inherited));
    }
    runs
}

fn run(text: &str, i: Inherited) -> InlineRun {
    InlineRun {
        text: text.to_owned(),
        style: i.run_style(None, None),
        link: None,
        image: None,
    }
}

fn detect_links(text: &str) -> Vec<(Range<usize>, LinkTarget)> {
    let mut found = Vec::new();
    let mut i = 0;
    // Where the run of non-whitespace around `i` ends. Looked up once per run:
    // searching it again from every position is quadratic.
    let mut end = 0;
    while i < text.len() {
        if i >= end {
            end = text[i..]
                .find(char::is_whitespace)
                .map_or(text.len(), |n| i + n);
        }
        let token = &text[i..end];
        // Cheap checks first: the others read the whole token.
        if token.len() <= MAX_LINK_LEN
            && ["http://", "https://", "matrix:", "@", "!", "#"]
                .iter()
                .any(|start| token.starts_with(start))
            && is_token_boundary(text, i)
        {
            let found_here = if token.starts_with(['@', '!', '#']) {
                leading_matrix_id(token).map(|id| (id.len(), LinkTarget::Mention(mention_of(id))))
            } else {
                let link = trim_url_punctuation(token);
                safe_link(link).map(|target| (link.len(), target))
            };
            if let Some((n, target)) = found_here {
                found.push((i..i + n, target));
                i += n;
                continue;
            }
        }
        i += char_len_at(text, i);
    }
    found
}

fn is_token_boundary(text: &str, i: usize) -> bool {
    i == 0
        || text[..i]
            .chars()
            .next_back()
            .is_some_and(char::is_whitespace)
        || "(<[\"'".contains(text[..i].chars().next_back().unwrap_or(' '))
}
fn char_len_at(text: &str, i: usize) -> usize {
    text[i..].chars().next().map(char::len_utf8).unwrap_or(1)
}
fn trim_url_punctuation(token: &str) -> &str {
    // How many closing brackets have no opening one. Counted once: recounting
    // for every trimmed character is quadratic.
    let surplus = |open: char, close: char| {
        token.chars().fold(0isize, |n, c| {
            n + isize::from(c == close) - isize::from(c == open)
        })
    };
    let mut round = surplus('(', ')');
    let mut square = surplus('[', ']');
    let mut curly = surplus('{', '}');
    let mut end = token.len();
    while let Some(c) = token[..end].chars().next_back() {
        match c {
            '.' | ',' | '!' | '?' | ';' | ':' | '"' | '\'' => {}
            ')' if round > 0 => round -= 1,
            ']' if square > 0 => square -= 1,
            '}' if curly > 0 => curly -= 1,
            _ => break,
        }
        end -= c.len_utf8();
    }
    &token[..end]
}

fn text_content(node: &NodeRef) -> String {
    match node.data() {
        NodeData::Text(contents) => contents.borrow().to_string(),
        NodeData::Element(_) | NodeData::Document => {
            node.children().map(|child| text_content(&child)).collect()
        }
        _ => String::new(),
    }
}

fn trim_block_edges(blocks: &mut Vec<Block>) {
    blocks.retain(|b| match b {
        Block::Paragraph(r) | Block::Heading { content: r, .. } => {
            r.iter().any(|r| !r.text.trim().is_empty())
        }
        Block::CodeBlock { text, .. } => !text.is_empty(),
        Block::List { items, .. } => !items.is_empty(),
        Block::Table(rows) => !rows.is_empty(),
        Block::Details {
            summary, content, ..
        } => !summary.is_empty() || !content.is_empty(),
        _ => true,
    });
}
fn blocks_text(blocks: &[Block]) -> String {
    blocks
        .iter()
        .map(|b| match b {
            Block::Paragraph(r) | Block::Heading { content: r, .. } => {
                r.iter().map(|x| x.text.as_str()).collect()
            }
            Block::CodeBlock { text, .. } => text.clone(),
            Block::BlockQuote(b) => blocks_text(b),
            Block::List { items, .. } => items
                .iter()
                .map(|item| blocks_text(item))
                .collect::<Vec<_>>()
                .join(" "),
            Block::HorizontalRule => String::new(),
            Block::Details {
                summary, content, ..
            } => {
                let summary: String = summary.iter().map(|run| run.text.as_str()).collect();
                format!("{summary} {}", blocks_text(content))
            }
            Block::Table(rows) => rows
                .iter()
                .flatten()
                .flatten()
                .map(|r| r.text.as_str())
                .collect(),
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// More of them are a text like any other.
const MOST_LONE_EMOJI: usize = 3;

/// How many emoji `text` is, at most [`MOST_LONE_EMOJI`]; 0 for any other text.
fn lone_emoji(text: &str) -> usize {
    let s = text.trim();
    if s.is_empty() {
        return 0;
    }
    let chars: Vec<char> = s.chars().collect();
    let has_keycap = chars.contains(&'\u{20e3}');
    let is_emoji = |c: char| {
        matches!(c as u32, 0x1F000..=0x1FAFF | 0x2600..=0x27BF | 0x2300..=0x23FF)
            || (has_keycap && matches!(c, '0'..='9' | '#' | '*'))
    };
    let meaningful = chars.iter().filter(|&&c| is_emoji(c)).count();
    let emoji_graphemes = s
        .graphemes(true)
        .filter(|g| !g.chars().all(char::is_whitespace))
        .count();
    let alone = meaningful > 0
        && emoji_graphemes <= MOST_LONE_EMOJI
        && chars.iter().all(|&c| is_emoji(c) || matches!(c as u32, 0xFE0E..=0xFE0F | 0x200D | 0x20E3 | 0x1F3FB..=0x1F3FF | 0xE0020..=0xE007F) || c.is_whitespace());
    if alone { emoji_graphemes } else { 0 }
}

#[cfg(test)]
mod tests {
    #[test]
    fn formatted_lines_use_the_html_breaks() {
        let document = from_html(concat!(
            "<p>First line<br />\n  <strong>Second</strong>\n   line</p>\n",
            "<p>Next paragraph<br> \n <br>\n<br><br>Last line</p>\n"
        ));
        let [Block::Paragraph(first), Block::Paragraph(second)] = document.blocks.as_slice() else {
            panic!("expected two paragraphs, got {:?}", document.blocks);
        };
        let text =
            |runs: &[InlineRun]| runs.iter().map(|run| run.text.as_str()).collect::<String>();
        assert_eq!(text(first), "First line\nSecond line");
        assert_eq!(text(second), "Next paragraph\n\nLast line");
        assert!(
            first
                .iter()
                .any(|run| run.text == "Second" && run.style.bold)
        );
    }

    #[test]
    fn plain_text_keeps_one_blank_line_and_indentation() {
        let document = from_plain("First line\r\nSecond line\r\n \t\r\n\r\n\r\n  Last line");
        assert_eq!(text(&document), "First line\nSecond line\n\n  Last line");
    }

    #[test]
    fn code_blocks_keep_internal_whitespace() {
        let document = from_html("<pre><code>one\n\n\n  two</code></pre>");
        assert_eq!(text(&document), "one\n\n\n  two");
    }

    #[test]
    fn inline_markup_without_a_paragraph_is_one_paragraph() {
        // What Diddy sends for "**bold** _italic_ `code` and a [link](…)":
        // Markdown output without `<p>` around a single line.
        let document = from_html(
            "<strong>bold</strong> <em>italic</em> <code>code</code> and a <a href=\"https://example.org\">link</a>",
        );
        let [Block::Paragraph(runs)] = document.blocks.as_slice() else {
            panic!("expected one paragraph, got {:?}", document.blocks);
        };
        let text: String = runs.iter().map(|run| run.text.as_str()).collect();
        assert_eq!(text, "bold italic code and a link");
        assert!(runs[0].style.bold && runs[2].style.italic && runs[4].style.code);
        assert!(runs.last().is_some_and(|run| run.link.is_some()));
    }

    #[test]
    fn inline_runs_end_at_the_next_block() {
        let document = from_html("before <em>mid</em><ul><li>one</li></ul>after");
        assert!(matches!(
            document.blocks.as_slice(),
            [Block::Paragraph(first), Block::List { .. }, Block::Paragraph(last)]
                if first.iter().map(|r| r.text.as_str()).collect::<String>() == "before mid"
                    && last[0].text == "after"
        ));
    }

    #[test]
    fn a_horizontal_rule_is_not_a_heading() {
        let document = from_html("<p>a</p><hr><p>b</p>");
        assert!(matches!(document.blocks[1], Block::HorizontalRule));
    }
    use super::*;
    fn text(doc: &Document) -> String {
        blocks_text(&doc.blocks)
    }
    fn all_runs(blocks: &[Block]) -> Vec<&InlineRun> {
        let mut out = Vec::new();
        for block in blocks {
            match block {
                Block::Paragraph(r) | Block::Heading { content: r, .. } => out.extend(r),
                Block::List { items, .. } => {
                    out.extend(items.iter().flat_map(|item| all_runs(item)))
                }
                Block::BlockQuote(b) => out.extend(all_runs(b)),
                Block::Table(rows) => out.extend(rows.iter().flatten().flatten()),
                _ => {}
            }
        }
        out
    }

    #[test]
    fn sanitizer_drops_dangerous_content_and_tags() {
        let d = from_html(
            "<p>ok<script>alert(1)</script><style>x</style><unknown>safe</unknown><a href='javascript:alert(1)'>bad</a></p>",
        );
        assert_eq!(text(&d), "oksafebad");
        assert!(all_runs(&d.blocks).iter().all(|r| r.link.is_none()));
    }
    #[test]
    fn nesting_inherits_styles_and_links() {
        let d = from_html("<p><b>x<i>y</i></b> <a href='https://e.test'>z</a></p>");
        let r = all_runs(&d.blocks);
        assert!(r[0].style.bold);
        assert!(r[1].style.bold && r[1].style.italic);
        assert_eq!(
            r.iter().find(|run| run.text == "z").unwrap().link,
            Some(LinkTarget::Url("https://e.test".into()))
        );
    }
    #[test]
    fn mx_reply_is_removed() {
        assert_eq!(
            text(&from_html("<mx-reply>old quote</mx-reply><p>new</p>")),
            "new"
        );
    }
    #[test]
    fn raised_and_lowered_text_is_written_with_its_own_letters() {
        let shown = |html: &str| blocks_text(&from_html(html).blocks);
        assert_eq!(shown("H<sub>2</sub>O, 5 m<sup>2</sup>"), "H₂O, 5 m²");
        assert_eq!(shown("1<sup>st</sup>, x<sup>n+1</sup>"), "1ˢᵗ, xⁿ⁺¹");
        assert_eq!(
            shown("note<sup><a href='https://x.org'>[1]</a></sup>"),
            "note[¹]"
        );
        assert_eq!(shown("x<sup>q</sup> y<sub>b c</sub>"), "x^(q) y_(b c)");
        // Every letter has its counterpart.
        for (script, letters) in [
            (Script::Super, "0123456789+-=()abcxyzABW"),
            (Script::Sub, "0123456789+-=()aehx"),
        ] {
            let written = script.write(letters).unwrap();
            assert_eq!(written.chars().count(), letters.chars().count());
            assert!(!written.chars().any(|ch| ch.is_ascii()), "{written}");
        }
    }

    #[test]
    fn details_keep_the_summary_apart() {
        let details = |html: &str| match from_html(html).blocks.as_slice() {
            [
                Block::Details {
                    summary,
                    open,
                    content,
                },
            ] => (
                summary
                    .iter()
                    .map(|run| run.text.clone())
                    .collect::<String>(),
                *open,
                content.len(),
            ),
            other => panic!("{other:?}"),
        };
        let log =
            "<details><summary>The <b>log</b></summary>one<pre><code>two</code></pre></details>";
        assert_eq!(details(log), ("The log".into(), false, 2));
        assert_eq!(
            details("<details open><p>one</p></details>"),
            (String::new(), true, 1)
        );
        assert!(from_html("<details></details>").blocks.is_empty());
    }

    #[test]
    fn a_table_has_a_bold_head_and_keeps_its_caption() {
        let html = "<table><caption>Prices</caption><tr><th>Plant</th></tr><tr><td>Basil</td></tr></table>";
        let blocks = from_html(html).blocks;
        let [Block::Paragraph(caption), Block::Table(rows)] = blocks.as_slice() else {
            panic!("{blocks:?}");
        };
        assert_eq!(caption[0].text, "Prices");
        assert!(rows[0][0][0].style.bold && !rows[1][0][0].style.bold);
    }

    #[test]
    fn list_start_and_code_language_are_kept() {
        let d = from_html(
            "<ol start='4'><li>a</li></ol><pre><code class='language-rust'>fn main()</code></pre>",
        );
        assert!(matches!(
            &d.blocks[0],
            Block::List {
                ordered: true,
                start: 4,
                ..
            }
        ));
        assert!(matches!(&d.blocks[1],Block::CodeBlock{language:Some(l),..} if l=="rust"));
    }
    #[test]
    fn color_and_spoiler_are_kept() {
        let d = from_html(
            "<span data-mx-color='#abc' data-mx-bg-color='#123456'>x</span><span data-mx-spoiler='hidden'>secret</span>",
        );
        let r = all_runs(&d.blocks);
        assert_eq!(r[0].style.foreground.as_deref(), Some("#abc"));
        assert_eq!(r[0].style.background.as_deref(), Some("#123456"));
        assert!(r[1].style.spoiler);
    }

    #[test]
    fn image_sources_are_restricted_to_mxc() {
        let d = from_html(
            "<p><img src='https://evil.test/a' alt='external'><img src='mxc://server/id' alt='local'></p>",
        );
        let runs = all_runs(&d.blocks);
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].text, "local");
        assert_eq!(runs[0].link, None);
        assert_eq!(
            runs[0].image,
            Some(InlineImage {
                mxc: "mxc://server/id".into(),
                emoticon: false,
                size: None,
            })
        );
    }

    #[test]
    fn emoticons_keep_their_alt_text_and_size() {
        let d = from_html(
            "<p>hi <img data-mx-emoticon src='mxc://s/party' alt=':party:' title='Party' height='32' width='32'> <img src='mxc://s/pic' title='A picture' width='640' height='480'></p>",
        );
        let runs = all_runs(&d.blocks);
        let images: Vec<_> = runs.iter().filter(|run| run.image.is_some()).collect();
        assert_eq!(images.len(), 2);
        assert_eq!(images[0].text, ":party:");
        let emoticon = images[0].image.as_ref().expect("an image");
        assert!(emoticon.emoticon);
        assert_eq!(emoticon.size, Some((32, 32)));
        assert_eq!(images[1].text, "A picture");
        assert!(!images[1].image.as_ref().expect("an image").emoticon);
        assert_eq!(
            images[1].image.as_ref().expect("an image").size,
            Some((640, 480))
        );
    }

    #[test]
    fn nested_lists_stay_inside_their_item() {
        let d = from_html("<ul><li>one<ul><li>inner</li></ul></li><li>two</li></ul>");
        let [Block::List { items, .. }] = d.blocks.as_slice() else {
            panic!("expected one list, got {:?}", d.blocks);
        };
        assert_eq!(items.len(), 2);
        assert!(matches!(
            items[0].as_slice(),
            [Block::Paragraph(_), Block::List { items: inner, .. }] if inner.len() == 1
        ));
        assert!(matches!(items[1].as_slice(), [Block::Paragraph(_)]));
    }

    #[test]
    fn matrix_links_resolve_user_and_room_mentions() {
        let d = from_html(
            "<p><a href='https://matrix.to/#/@a:example.org'>Alice</a> <a href='matrix:roomid/!r:example.org'>Room</a></p>",
        );
        let runs = all_runs(&d.blocks);
        assert!(matches!(
            runs[0].link,
            Some(LinkTarget::Mention(Mention::User(_)))
        ));
        assert!(matches!(
            runs[2].link,
            Some(LinkTarget::Mention(Mention::Room(_)))
        ));
    }
    #[test]
    fn linkify_handles_punctuation_parentheses_and_matrix_ids() {
        let d = from_plain("See https://e.test/a_(b). and @user:example.org!");
        let r = all_runs(&d.blocks);
        assert_eq!(
            r.iter().find(|r| r.text.starts_with("https")).unwrap().text,
            "https://e.test/a_(b)"
        );
        assert!(
            r.iter()
                .any(|r| matches!(r.link, Some(LinkTarget::Mention(Mention::User(_)))))
        );
    }

    /// The mentions of a text, each as it is written.
    fn mentioned(document: &Document) -> Vec<String> {
        all_runs(&document.blocks)
            .iter()
            .filter(|run| matches!(run.link, Some(LinkTarget::Mention(_))))
            .map(|run| run.text.clone())
            .collect()
    }

    #[test]
    fn only_matrix_ids_in_a_text_are_mentions() {
        for text in [
            "Fix #123, see #general",
            "meet @ 5pm or @noon",
            "!important: read this!",
            "lunch @12:30 or (@1:15pm)",
            "# title",
            "a@b.org",
        ] {
            assert!(mentioned(&from_plain(text)).is_empty(), "{text:?}");
            assert!(mentioned(&from_html(text)).is_empty(), "{text:?}");
        }
        let d = from_plain(
            "Ask (@ava:example.org), <@noah:example.org> or „x\" @mia:example.org’s room, \
             #lounge:example.org、または [!abc:example.org:8448]!",
        );
        assert_eq!(
            mentioned(&d),
            [
                "@ava:example.org",
                "@noah:example.org",
                "@mia:example.org",
                "#lounge:example.org",
                "!abc:example.org:8448",
            ]
        );
    }

    #[test]
    fn a_link_to_no_matrix_id_is_a_web_link_or_none() {
        let link = |href: &str| {
            let d = from_html(&format!("<a href='{href}'>x</a>"));
            all_runs(&d.blocks)[0].link.clone()
        };
        let dead = "https://matrix.to/#/#123";
        assert_eq!(link(dead), Some(LinkTarget::Url(dead.into())));
        assert_eq!(link("matrix:r/#123"), None);
        assert_eq!(
            link("https://matrix.to/#/%23rust%3Aexample.org"),
            Some(LinkTarget::Mention(Mention::Room(
                "#rust:example.org".into()
            )))
        );
    }

    #[test]
    fn a_link_leads_to_the_same_in_html_and_in_plain_text() {
        let message = Mention::Room(diddy_core::RoomLink {
            event_id: Some("$event".into()),
            via: vec!["example.org".into()],
            ..diddy_core::RoomLink::from("!r:example.org")
        });
        for (link, target) in [
            (
                "https://matrix.to/#/!r:example.org/$event?via=example.org",
                message.clone(),
            ),
            (
                "matrix:roomid/r:example.org/e/event?via=example.org",
                message,
            ),
            (
                "matrix:r/lounge:example.org",
                Mention::Room("#lounge:example.org".into()),
            ),
            (
                "matrix:u/ava:example.org?action=chat",
                Mention::User("@ava:example.org".into()),
            ),
        ] {
            for d in [
                from_plain(&format!("Look: {link}.")),
                from_html(&format!("Look: {link}.")),
                from_html(&format!("<a href='{link}'>Look</a>")),
            ] {
                let links: Vec<_> = all_runs(&d.blocks)
                    .iter()
                    .filter_map(|run| run.link.clone())
                    .collect();
                assert_eq!(links, [LinkTarget::Mention(target.clone())], "{link}");
            }
        }
        for text in [
            "matrix: a protocol",
            "matrix:",
            "matrix:x",
            "dot-matrix:r/a:b.org",
        ] {
            let d = from_plain(text);
            assert!(all_runs(&d.blocks).iter().all(|run| run.link.is_none()));
        }
    }

    #[test]
    fn emoji_only_detection_is_bounded() {
        for (text, count) in [
            ("😂", 1),
            ("👨‍👩‍👧‍👦", 1),
            ("👍🏽", 1),
            ("😀 😎", 2),
            ("😀😎😁", 3),
            ("😀 hello", 0),
            ("😀 😎 😁 😍", 0),
            ("😀😎😁😍", 0),
            ("", 0),
        ] {
            assert_eq!(from_plain(text).lone_emoji, count, "{text}");
        }
        assert_eq!(from_html("<p>😂</p>").lone_emoji, 1);
    }

    #[test]
    fn hostile_plain_text_is_linked_in_linear_time() {
        // Each of these took from seconds to hours before (cubic).
        for body in [
            ["(".repeat(30_000), ")".repeat(30_000)].concat(),
            "'!".repeat(30_000),
            format!("http://a{}", ")".repeat(60_000)),
            "(http://a".repeat(6_000),
            "(@".repeat(30_000),
            "(#".repeat(30_000),
            "(!".repeat(30_000),
            "[<(\"'".repeat(12_000),
        ] {
            let started = std::time::Instant::now();
            let document = from_plain(&body);
            let took = started.elapsed();
            assert!(took.as_secs() < 2, "{:?} took {took:?}", &body[..12]);
            assert_eq!(text(&document), body);
        }
    }

    #[test]
    fn only_links_of_a_sane_length_are_links() {
        let urls = |d: &Document| {
            all_runs(&d.blocks)
                .iter()
                .filter(|r| r.link.is_some())
                .count()
        };
        let fits = format!("https://e.test/{}", "a".repeat(2_000));
        let long = format!("https://e.test/{}", "a".repeat(2_100));
        assert_eq!(urls(&from_plain(&fits)), 1);
        assert_eq!(urls(&from_plain(&long)), 0);
        assert_eq!(urls(&from_html(&format!("<a href='{fits}'>x</a>"))), 1);
        assert_eq!(urls(&from_html(&format!("<a href='{long}'>x</a>"))), 0);
        // Surplus brackets and punctuation still come off, matched ones stay.
        assert_eq!(
            trim_url_punctuation("https://e.test/[a]_{b}_(c))]}.!"),
            "https://e.test/[a]_{b}_(c)"
        );
    }

    #[test]
    fn deeply_nested_html_fits_on_a_small_stack() {
        // A second line behind the sanitizer; a stack overflow aborts Diddy.
        std::thread::Builder::new()
            .stack_size(512 << 10)
            .spawn(|| {
                // The parser itself is quadratic for block tags: fewer of them,
                // still far more than fit on this stack without the limit.
                for (open, levels) in [
                    ("<x>", 20_000),
                    ("<b>", 20_000),
                    ("<span>", 20_000),
                    ("<table><tr><td><x>", 20_000),
                    ("<blockquote>", 5_000),
                    ("<ul><li>", 5_000),
                    ("<div>", 5_000),
                    ("<pre><x>", 5_000),
                    ("<a href='https://e.test'>a<table>", 5_000),
                ] {
                    let document = from_html(&format!("before {}", open.repeat(levels)));
                    assert!(!document.blocks.is_empty(), "{open}");
                }
            })
            .expect("a thread")
            .join()
            .expect("no panic");
    }

    #[test]
    fn sanitized_html_that_multiplies_on_reparsing_stays_small() {
        // What the sanitizer makes of `<p><button><code …>…<div>x</div>…`,
        // 64 KiB of it: every <div> would open all 90 <code> again.
        let codes: String = (0..90)
            .map(|i| format!("<code class=\"language-{i}\">"))
            .collect();
        let html = format!("<p>{codes}{}", "<div>x</div>".repeat(5_000));
        let document = from_html(&html);
        let runs: usize = document
            .blocks
            .iter()
            .map(|block| match block {
                Block::Paragraph(runs) => runs.len(),
                _ => 0,
            })
            .sum();
        assert!(document.blocks.len() + runs < 2_000, "{runs}");
        assert!(!document.blocks.is_empty());
    }

    #[test]
    fn nesting_up_to_the_limit_is_kept() {
        let nested = |levels: u32| {
            let levels = levels as usize;
            text(&from_html(&format!(
                "a {}deep{} z",
                "<x>".repeat(levels),
                "</x>".repeat(levels)
            )))
        };
        assert_eq!(nested(MAX_NESTING), "a deep z");
        assert_eq!(nested(MAX_NESTING + 1), "a z");
    }
}
