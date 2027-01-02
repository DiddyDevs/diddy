//! Lays the runs of a paragraph out as one flow of text.
//!
//! The browser draws a message's HTML as ordinary inline text: bold words, links,
//! inline code and mentions wrap inside the same line box. GPUI has no inline
//! boxes, so a paragraph becomes one string with ranges instead: every styled run
//! is a [`Part`] of the string, and what needs more than a text style (the chip
//! around inline code, a mention pill, a spoiler box, a custom emoji) is a range
//! that the element in `inline.rs` decorates after the text has been laid out.
//!
//! Everything here is pure; the element only turns these ranges into pixels.

use std::borrow::Cow;
use std::collections::HashSet;
use std::ops::Range;
use std::rc::Rc;

use diddy_core::parse_matrix_link;

use super::parse::{InlineImage, InlineRun, LinkTarget, Mention};
use super::select::{Edit, normalize};

/// A no-break space as wide as a thin space. A chip, a pill or a spoiler gets one
/// on each side as its padding, so its neighbours do not touch the border.
pub const PAD: char = '\u{202F}';
/// A no-break space of an em's width and a smaller one, used to reserve room for
/// things the text system cannot lay out: custom emoji and small notes.
pub const WIDE_SPACE: char = '\u{00A0}';

/// What is drawn around a range of the flow.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BoxKind {
    /// Inline code: grey fill with a border.
    Code,
    /// A mention of a user or room.
    Mention,
    /// A mention of the signed-in user, or of the room being read.
    MentionOwn,
    /// A spoiler, hidden or not.
    Spoiler,
}

/// How a [`Part`] is styled. Colours stay semantic or as the sender wrote them; the
/// element resolves them against the theme.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Look {
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
    /// Drawn in the monospace font.
    pub code: bool,
    /// The sender's `data-mx-color` and `data-mx-bg-color`.
    pub foreground: Option<String>,
    pub background: Option<String>,
    /// A link: accent colour.
    pub link: bool,
    /// The range of a link that the pointer is over: underlined.
    pub hovered: bool,
    /// Inside a spoiler that has not been revealed: the text is invisible.
    pub hidden: bool,
    /// Inside a box: the colour of the box's text.
    pub boxed: Option<BoxKind>,
}

/// A piece of the flow's text with one [`Look`]. The parts partition the text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Part {
    pub range: Range<usize>,
    pub look: Look,
}

/// A range that gets a box drawn around it, padding included.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BoxSpan {
    pub range: Range<usize>,
    pub kind: BoxKind,
    /// A spoiler that has not been revealed: drawn over everything in it and
    /// not behind. An emoji has its own colours, so it cannot be made invisible.
    pub covers: bool,
}

/// What clicking a [`Target`] does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    Url(String),
    Mention(Mention),
    /// Reveals the spoiler with this ordinal within the paragraph.
    Reveal(usize),
}

/// A range that can be clicked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub range: Range<usize>,
    pub action: Action,
}

/// What an inline object shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SlotContent {
    /// A custom emoji, drawn at text height.
    Emoticon(InlineImage),
    /// A note such as " (edited)", drawn one size smaller than the text.
    Note(String),
    /// Nothing: whoever shows the text draws something there, see [`Flow::leave_room`].
    Room,
}

/// The size of notes such as " (edited)": one step below the message text.
pub const NOTE_SIZE: f32 = 13.;

/// Room in the text that an inline object is drawn into.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Slot {
    /// The placeholder spaces.
    pub range: Range<usize>,
    pub content: SlotContent,
    /// Shown instead while the object loads or if it fails.
    pub alt: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Flow {
    pub text: String,
    pub parts: Vec<Part>,
    pub boxes: Vec<BoxSpan>,
    pub targets: Vec<Target>,
    pub slots: Vec<Slot>,
    /// The links that were written out in the text and are shown as a pill.
    /// Copied as written, for the label leads nowhere elsewhere.
    pub written_links: Vec<Edit>,
}

impl Flow {
    /// Leaves room at the end of the text for what is drawn into the corner
    /// after it. `spaces` are as wide as that is. They stay together, so they
    /// go to a line of their own if the last one is full.
    pub fn leave_room(&mut self, spaces: &str) {
        let start = self.text.len();
        self.text.push(' ');
        self.text.push_str(spaces);
        let range = start..self.text.len();
        self.parts.push(Part {
            range: range.clone(),
            look: Look::default(),
        });
        self.slots.push(Slot {
            range,
            content: SlotContent::Room,
            alt: String::new(),
        });
    }
}

/// What the flow needs to know besides the runs.
pub struct FlowContext<'a> {
    pub mentions: &'a MentionContext,
    /// Whether the spoiler with this ordinal within the paragraph was revealed.
    pub revealed: &'a dyn Fn(usize) -> bool,
    /// The placeholder spaces that reserve room for an inline object.
    pub reserve: &'a dyn Fn(&SlotContent) -> String,
    /// Whether loading a custom emoji failed, so its alt text is shown instead.
    pub failed: &'a dyn Fn(&InlineImage) -> bool,
}

/// Looks up the name to show for a mention.
pub type LabelFn = Rc<dyn Fn(&Mention) -> Option<String>>;

/// Who is reading, for labelling and colouring mentions.
#[derive(Clone, Default)]
pub struct MentionContext {
    pub own_user: Option<String>,
    pub room: Option<String>,
    /// The main address of `room`.
    pub room_alias: Option<String>,
    /// The name to show for a user or room, when the app knows it.
    pub label: Option<LabelFn>,
}

impl std::fmt::Debug for MentionContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MentionContext")
            .field("own_user", &self.own_user)
            .field("room", &self.room)
            .finish_non_exhaustive()
    }
}

impl MentionContext {
    /// Whether the mention is of the signed-in user or of the room being read.
    pub fn is_own(&self, mention: &Mention) -> bool {
        match mention {
            Mention::User(id) => self.own_user.as_deref() == Some(id),
            Mention::Room(link) => {
                let room = Some(link.room.as_str());
                link.event_id.is_none()
                    && (self.room.as_deref() == room || self.room_alias.as_deref() == room)
            }
        }
    }

    /// The text of a mention pill: "@Display Name" for users, `#name` for rooms,
    /// else the text the sender's client wrote. A link to a message has its own
    /// text; one written out says less than the room it is in.
    pub fn label_of(&self, mention: &Mention, written: &str) -> String {
        let known = self.label.as_ref().and_then(|label| label(mention));
        match mention {
            Mention::User(id) => {
                let name = known
                    .filter(|name| !name.is_empty())
                    .or_else(|| {
                        let written = written.trim().trim_start_matches('@');
                        // A plain-text "@user:server" is not a name worth showing over the id.
                        (!written.is_empty() && !written.contains(':')).then(|| written.to_owned())
                    })
                    .unwrap_or_else(|| diddy_core::inbox::localpart(id).to_owned());
                format!("@{name}")
            }
            Mention::Room(link) => {
                let known = known.filter(|name| !name.is_empty());
                let written = Some(written.trim())
                    .filter(|text| !text.is_empty() && parse_matrix_link(text).is_none())
                    .map(str::to_owned);
                match link.event_id {
                    None => known.or(written).unwrap_or_else(|| link.room.clone()),
                    Some(_) => written.unwrap_or_else(|| {
                        // The ID of a room tells nobody anything.
                        let address = Some(&link.room).filter(|room| room.starts_with('#'));
                        match known.as_ref().or(address) {
                            Some(room) => diddy_i18n::t!("Message in {{room}}", room = room),
                            None => diddy_i18n::t!("Message in another room").to_owned(),
                        }
                    }),
                }
            }
        }
    }
}

/// One part of a paragraph: text and inline emoji flow together, a picture of its
/// own is a block between two flows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Piece<'a> {
    Flow(&'a [InlineRun]),
    Picture(&'a InlineRun),
}

/// Splits a paragraph at its pictures: images that are not custom emoji do not
/// sit inside a line of text.
pub fn split_pictures(runs: &[InlineRun]) -> Vec<Piece<'_>> {
    let is_picture = |run: &InlineRun| run.image.as_ref().is_some_and(|image| !image.emoticon);
    let mut pieces = Vec::new();
    let mut start = 0;
    for (index, run) in runs.iter().enumerate() {
        if is_picture(run) {
            if start < index {
                pieces.push(Piece::Flow(&runs[start..index]));
            }
            pieces.push(Piece::Picture(run));
            start = index + 1;
        }
    }
    if start < runs.len() {
        pieces.push(Piece::Flow(&runs[start..]));
    }
    pieces
}

pub const PICTURE_MAX_WIDTH: f32 = 296.;

/// The size to draw a picture of its own at: its own size, scaled down to fit
/// [`PICTURE_MAX_WIDTH`]. Without a size from the sender it takes the full width,
/// and its height follows from the picture.
pub fn picture_size(image: &InlineImage) -> (f32, Option<f32>) {
    match image.size {
        Some((w, h)) if w > 0 && h > 0 => {
            let width = (w as f32).min(PICTURE_MAX_WIDTH);
            (width, Some(width * h as f32 / w as f32))
        }
        _ => (PICTURE_MAX_WIDTH, None),
    }
}

/// Custom emoji are `1.33em` tall.
pub const EMOTICON_EM: f32 = 1.33;

/// The size to draw an image at: `(width, height)` in pixels.
pub fn emoticon_size(image: &InlineImage, font_size: f32) -> (f32, f32) {
    let height = font_size * EMOTICON_EM;
    let width = match image.size {
        Some((w, h)) if h > 0 => height * w as f32 / h as f32,
        _ => height,
    };
    // A banner is no emoji: keep it within a few text heights.
    (width.min(height * 4.), height)
}

/// A string of non-breaking spaces about `width` wide. `units` are the widths of
/// the spaces to use, widest first. The error is under half the narrowest unit.
pub fn spacer_for(width: f32, units: &[(char, f32)]) -> String {
    let mut spacer = String::new();
    let mut left = width;
    for &(character, unit) in units {
        if unit <= 0. {
            continue;
        }
        while left >= unit {
            spacer.push(character);
            left -= unit;
        }
    }
    // Round up when the rest is closer to one more narrow space than to none.
    if let Some(&(character, unit)) = units.iter().rfind(|(_, unit)| *unit > 0.)
        && left > unit / 2.
    {
        spacer.push(character);
    }
    spacer
}

/// Whether the flow of `runs` is the same whatever the [`FlowContext`], so it
/// can be built once: names, revealed spoilers, pictures and the room for notes
/// change from frame to frame, the text does not.
pub fn is_fixed(runs: &[InlineRun]) -> bool {
    runs.iter().all(|run| {
        !run.style.spoiler
            && !run.style.muted
            && run.image.is_none()
            && !matches!(run.link, Some(LinkTarget::Mention(_)))
    })
}

/// Builds the flow of `runs` that are [fixed](is_fixed).
pub fn build_fixed(runs: &[InlineRun]) -> Flow {
    build(
        runs,
        &FlowContext {
            mentions: &MentionContext::default(),
            revealed: &|_| false,
            reserve: &|_| String::new(),
            failed: &|_| false,
        },
    )
}

/// Builds the flow of `runs`.
pub fn build(runs: &[InlineRun], context: &FlowContext) -> Flow {
    let mut builder = Builder {
        flow: Flow::default(),
        context,
        spoilers: 0,
    };
    builder.runs(runs, false);
    builder.flow
}

struct Builder<'a> {
    flow: Flow,
    context: &'a FlowContext<'a>,
    spoilers: usize,
}

impl Builder<'_> {
    /// Appends `text` as one part.
    fn push(&mut self, text: &str, look: Look) -> Range<usize> {
        let start = self.flow.text.len();
        if text.is_empty() {
            return start..start;
        }
        self.flow.text.push_str(text);
        let range = start..self.flow.text.len();
        match self.flow.parts.last_mut() {
            Some(last) if last.look == look && last.range.end == start => {
                last.range.end = range.end
            }
            _ => self.flow.parts.push(Part {
                range: range.clone(),
                look,
            }),
        }
        range
    }

    fn pad(&mut self, boxed: BoxKind, hidden: bool) -> Range<usize> {
        let look = Look {
            boxed: Some(boxed),
            hidden,
            ..Look::default()
        };
        self.push(&PAD.to_string(), look)
    }

    fn runs(&mut self, runs: &[InlineRun], hidden_by_parent: bool) {
        let mut index = 0;
        while index < runs.len() {
            let run = &runs[index];
            let rest = &runs[index..];
            let taken = if run.style.spoiler {
                self.spoiler(rest, hidden_by_parent)
            } else if let Some(LinkTarget::Mention(mention)) = &run.link {
                self.mention(rest, mention, hidden_by_parent)
            } else if run.style.code && run.image.is_none() {
                self.code(rest, hidden_by_parent)
            } else if let Some(LinkTarget::Url(url)) = &run.link {
                self.link(rest, url, hidden_by_parent)
            } else {
                self.plain(run, hidden_by_parent, false);
                1
            };
            index += taken.max(1);
        }
    }

    /// A spoiler: the consecutive spoiler runs, boxed, hidden until revealed.
    fn spoiler(&mut self, runs: &[InlineRun], hidden_by_parent: bool) -> usize {
        let count = runs
            .iter()
            .take_while(|run| run.style.spoiler)
            .count()
            .max(1);
        let ordinal = self.spoilers;
        self.spoilers += 1;
        let hidden = !(self.context.revealed)(ordinal);
        let start = self.flow.text.len();
        self.pad(BoxKind::Spoiler, hidden);
        let inner = hidden_by_parent || hidden;
        // Inside the spoiler the runs are laid out as usual, without opening another.
        let mut stripped: Vec<InlineRun> = runs[..count].to_vec();
        for run in &mut stripped {
            run.style.spoiler = false;
        }
        let (boxes, targets) = (self.flow.boxes.len(), self.flow.targets.len());
        self.runs(&stripped, inner);
        self.pad(BoxKind::Spoiler, hidden);
        let range = start..self.flow.text.len();
        if hidden {
            // A chip or a pill would tell something about what is hidden, and
            // the click that reveals it must not follow a link in it.
            self.flow.boxes.truncate(boxes);
            self.flow.targets.truncate(targets);
            self.flow.targets.push(Target {
                range: range.clone(),
                action: Action::Reveal(ordinal),
            });
        }
        self.flow.boxes.push(BoxSpan {
            range,
            kind: BoxKind::Spoiler,
            covers: hidden,
        });
        count
    }

    /// A mention pill: the consecutive runs of one `matrix.to` link, as one label.
    fn mention(&mut self, runs: &[InlineRun], mention: &Mention, hidden_by_parent: bool) -> usize {
        let count = runs
            .iter()
            .take_while(|run| {
                matches!(&run.link, Some(LinkTarget::Mention(other)) if other == mention)
                    && !run.style.spoiler
            })
            .count()
            .max(1);
        let written: String = runs[..count].iter().map(|run| run.text.as_str()).collect();
        let kind = if self.context.mentions.is_own(mention) {
            BoxKind::MentionOwn
        } else {
            BoxKind::Mention
        };
        let label = self.context.mentions.label_of(mention, &written);
        let first = &runs[0];
        let start = self.flow.text.len();
        self.pad(kind, hidden_by_parent);
        self.push(
            &label,
            Look {
                bold: first.style.bold,
                italic: first.style.italic,
                strike: first.style.strike,
                hidden: hidden_by_parent,
                boxed: Some(kind),
                ..Look::default()
            },
        );
        let shown = start + PAD.len_utf8()..self.flow.text.len();
        self.pad(kind, hidden_by_parent);
        let range = start..self.flow.text.len();
        self.flow.boxes.push(BoxSpan {
            range: range.clone(),
            kind,
            covers: false,
        });
        self.flow.targets.push(Target {
            range,
            action: Action::Mention(mention.clone()),
        });
        if !hidden_by_parent && parse_matrix_link(&written).as_ref() == Some(mention) {
            self.flow.written_links.push(Edit {
                range: shown,
                with: written,
            });
        }
        count
    }

    /// Inline code: the consecutive code runs, in one chip.
    fn code(&mut self, runs: &[InlineRun], hidden_by_parent: bool) -> usize {
        let count = runs
            .iter()
            .take_while(|run| run.style.code && run.image.is_none() && !run.style.spoiler)
            .count()
            .max(1);
        let start = self.flow.text.len();
        self.pad(BoxKind::Code, hidden_by_parent);
        for run in &runs[..count] {
            self.plain(run, hidden_by_parent, true);
        }
        self.pad(BoxKind::Code, hidden_by_parent);
        let range = start..self.flow.text.len();
        self.flow.boxes.push(BoxSpan {
            range: range.clone(),
            kind: BoxKind::Code,
            covers: false,
        });
        // `<a><code>…</code></a>`: the whole chip is the link.
        if let Some(LinkTarget::Url(url)) = &runs[0].link {
            self.flow.targets.push(Target {
                range,
                action: Action::Url(url.clone()),
            });
        }
        count
    }

    /// A link: the consecutive runs of the same address are one click target.
    fn link(&mut self, runs: &[InlineRun], url: &str, hidden_by_parent: bool) -> usize {
        let same = |run: &InlineRun| {
            matches!(&run.link, Some(LinkTarget::Url(other)) if other == url)
                && !run.style.spoiler
                && !run.style.code
        };
        let count = runs.iter().take_while(|run| same(run)).count().max(1);
        let start = self.flow.text.len();
        for run in &runs[..count] {
            self.plain(run, hidden_by_parent, false);
        }
        let range = start..self.flow.text.len();
        if !range.is_empty() {
            self.flow.targets.push(Target {
                range,
                action: Action::Url(url.to_owned()),
            });
        }
        count
    }

    /// One run as a part, or a slot for an emoji or a note.
    fn plain(&mut self, run: &InlineRun, hidden_by_parent: bool, in_chip: bool) {
        if run.style.muted && !run.text.is_empty() {
            // A note is smaller than the text around it, which one text cannot do:
            // it gets room in the line and is drawn on top.
            let content = SlotContent::Note(run.text.clone());
            let spaces = (self.context.reserve)(&content);
            let range = self.push(
                &spaces,
                Look {
                    hidden: hidden_by_parent,
                    ..Look::default()
                },
            );
            self.flow.slots.push(Slot {
                range,
                content,
                alt: run.text.clone(),
            });
            return;
        }
        if let Some(image) = run
            .image
            .as_ref()
            .filter(|image| image.emoticon && !(self.context.failed)(image))
        {
            let content = SlotContent::Emoticon(image.clone());
            let spaces = (self.context.reserve)(&content);
            let range = self.push(
                &spaces,
                Look {
                    hidden: hidden_by_parent,
                    ..Look::default()
                },
            );
            self.flow.slots.push(Slot {
                range,
                content,
                alt: run.text.clone(),
            });
            return;
        }
        let style = &run.style;
        let boxed = if in_chip { Some(BoxKind::Code) } else { None };
        self.push(
            &run.text,
            Look {
                bold: style.bold,
                italic: style.italic,
                underline: style.underline,
                strike: style.strike,
                code: style.code,
                foreground: style.foreground.clone(),
                background: style.background.clone(),
                link: matches!(run.link, Some(LinkTarget::Url(_))),
                hovered: false,
                hidden: hidden_by_parent,
                boxed,
            },
        );
    }
}

/// What to change in the flow's text to copy it as plain text: the padding of
/// pills, chips and spoilers goes, so does text that is still hidden by a
/// spoiler and the small notes such as "(edited)", a custom emoji is replaced by
/// its alt text and the label of a link that was written out by that link.
pub fn copy_edits(flow: &Flow) -> Vec<Edit> {
    let pad = PAD.len_utf8();
    let nothing = |range: Range<usize>| Edit {
        range,
        with: String::new(),
    };
    let mut edits = Vec::new();
    for span in &flow.boxes {
        edits.push(nothing(span.range.start..span.range.start + pad));
        edits.push(nothing(span.range.end - pad..span.range.end));
    }
    edits.extend(
        flow.parts
            .iter()
            .filter(|part| part.look.hidden)
            .map(|part| nothing(part.range.clone())),
    );
    edits.extend(flow.written_links.iter().cloned());
    for slot in &flow.slots {
        edits.push(Edit {
            range: slot.range.clone(),
            with: match slot.content {
                SlotContent::Emoticon(_) => slot.alt.clone(),
                SlotContent::Note(_) | SlotContent::Room => String::new(),
            },
        });
    }
    normalize(edits)
}

/// Whether a link is one to hand to the system browser.
pub fn is_web_link(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    lower.starts_with("https://") || lower.starts_with("http://")
}

/// Marks the parts inside `hovered` as hovered, splitting parts at its edges.
pub fn with_hover<'a>(parts: &'a [Part], hovered: Option<&Range<usize>>) -> Cow<'a, [Part]> {
    let Some(hovered) = hovered else {
        return Cow::Borrowed(parts);
    };
    let mut result = Vec::with_capacity(parts.len() + 2);
    for part in parts {
        let start = part.range.start.max(hovered.start);
        let end = part.range.end.min(hovered.end);
        if start >= end {
            result.push(part.clone());
            continue;
        }
        if part.range.start < start {
            result.push(Part {
                range: part.range.start..start,
                look: part.look.clone(),
            });
        }
        let mut look = part.look.clone();
        look.hovered = true;
        result.push(Part {
            range: start..end,
            look,
        });
        if end < part.range.end {
            result.push(Part {
                range: end..part.range.end,
                look: part.look.clone(),
            });
        }
    }
    Cow::Owned(result)
}

/// The ordinals of the spoilers revealed so far in the paragraph `scope`.
pub fn revealed_ordinals(revealed: &HashSet<String>, scope: &str) -> HashSet<usize> {
    revealed
        .iter()
        .filter_map(|key| key.strip_prefix(scope)?.strip_prefix('#')?.parse().ok())
        .collect()
}

/// The key under which a revealed spoiler is remembered.
pub fn reveal_key(scope: &str, ordinal: usize) -> String {
    format!("{scope}#{ordinal}")
}

/// One visual line of laid-out text, for placing boxes on it.
#[derive(Clone, Debug)]
pub struct VisualLine {
    /// The bytes of the whole flow that sit on this line.
    pub range: Range<usize>,
    /// The line's distance from the top of the text, in line heights.
    pub row: usize,
}

/// A piece of a range on one visual line.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Segment {
    pub row: usize,
    /// From the line's left edge.
    pub x: f32,
    pub width: f32,
    /// Whether the range starts / ends here, to round that side's corners.
    pub first: bool,
    pub last: bool,
}

/// Cuts `range` into one segment per visual line it touches. `x_of` gives the
/// distance from a line's left edge to the start of a byte of that line.
pub fn segments(
    range: &Range<usize>,
    lines: &[VisualLine],
    x_of: &dyn Fn(&VisualLine, usize) -> f32,
) -> Vec<Segment> {
    let mut result = Vec::new();
    for line in lines {
        let start = range.start.max(line.range.start);
        let end = range.end.min(line.range.end);
        if start >= end {
            continue;
        }
        let x0 = x_of(line, start);
        let x1 = x_of(line, end);
        result.push(Segment {
            row: line.row,
            x: x0,
            width: (x1 - x0).max(0.),
            first: start == range.start,
            last: end == range.end,
        });
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rich_text::parse::{Block, from_html, from_plain};

    fn runs_of(html: &str) -> Vec<InlineRun> {
        match from_html(html).blocks.into_iter().next() {
            Some(Block::Paragraph(runs)) => runs,
            other => panic!("expected a paragraph, got {other:?}"),
        }
    }

    fn flow_with(runs: &[InlineRun], mentions: &MentionContext, revealed: &[usize]) -> Flow {
        let revealed: HashSet<usize> = revealed.iter().copied().collect();
        let revealed = move |ordinal: usize| revealed.contains(&ordinal);
        let reserve = |_: &SlotContent| "\u{a0}\u{a0}\u{a0}".to_owned();
        build(
            runs,
            &FlowContext {
                mentions,
                revealed: &revealed,
                reserve: &reserve,
                failed: &|image: &InlineImage| image.mxc.contains("broken"),
            },
        )
    }

    fn flow_of(html: &str) -> Flow {
        flow_with(&runs_of(html), &MentionContext::default(), &[])
    }

    fn slice<'a>(flow: &'a Flow, range: &Range<usize>) -> &'a str {
        &flow.text[range.clone()]
    }

    fn assert_partition(flow: &Flow) {
        let mut at = 0;
        for part in &flow.parts {
            assert_eq!(part.range.start, at, "parts leave a gap in {flow:?}");
            assert!(part.range.end > part.range.start);
            at = part.range.end;
        }
        assert_eq!(at, flow.text.len(), "parts stop short in {flow:?}");
    }

    #[test]
    fn plain_bold_link_and_code_are_one_string() {
        let flow = flow_of(
            "<p>some <b>bold</b> and a <a href=\"https://example.org\">link</a> then <code>code</code> end</p>",
        );
        assert_eq!(
            flow.text,
            format!("some bold and a link then {PAD}code{PAD} end")
        );
        assert_partition(&flow);
        let bold = flow.parts.iter().find(|part| part.look.bold).expect("bold");
        assert_eq!(slice(&flow, &bold.range), "bold");
        let link = flow.parts.iter().find(|part| part.look.link).expect("link");
        assert_eq!(slice(&flow, &link.range), "link");
        assert_eq!(
            flow.targets,
            vec![Target {
                range: link.range.clone(),
                action: Action::Url("https://example.org".into()),
            }]
        );
        let [chip] = flow.boxes.as_slice() else {
            panic!("expected one chip, got {:?}", flow.boxes);
        };
        assert_eq!(chip.kind, BoxKind::Code);
        assert_eq!(slice(&flow, &chip.range), format!("{PAD}code{PAD}"));
        let code = flow.parts.iter().find(|part| part.look.code).expect("code");
        assert_eq!(slice(&flow, &code.range), "code");
    }

    #[test]
    fn a_fixed_flow_does_not_depend_on_the_context() {
        let html = "<p>a <b>b</b> <code>c</code> <a href=\"https://a.org\">d</a><br>\
                    <span data-mx-color=\"#ff0000\">e</span></p>";
        let runs = runs_of(html);
        assert!(is_fixed(&runs));
        let context = MentionContext {
            own_user: Some("@ava:a.org".into()),
            label: Some(Rc::new(|_| Some("Ava".into()))),
            ..MentionContext::default()
        };
        assert_eq!(build_fixed(&runs), flow_with(&runs, &context, &[0, 1]));
    }

    #[test]
    fn what_changes_between_frames_is_not_fixed() {
        for html in [
            "<p>a <span data-mx-spoiler>b</span></p>",
            "<p>a <a href=\"https://matrix.to/#/@ava:a.org\">Ava</a></p>",
            "<p>a <img data-mx-emoticon src=\"mxc://a.org/b\" alt=\":b:\"></p>",
        ] {
            assert!(!is_fixed(&runs_of(html)), "{html}");
        }
        let mut edited = runs_of("<p>a</p>");
        edited[0].style.muted = true;
        assert!(!is_fixed(&edited));
    }

    #[test]
    fn a_note_gets_a_slot_on_the_last_line() {
        let mut runs = runs_of("<p>hello</p>");
        runs.push(InlineRun {
            text: " (edited)".into(),
            style: crate::rich_text::RunStyle {
                muted: true,
                ..Default::default()
            },
            link: None,
            image: None,
        });
        let flow = flow_with(&runs, &MentionContext::default(), &[]);
        assert_eq!(flow.text, "hello\u{a0}\u{a0}\u{a0}");
        let [slot] = flow.slots.as_slice() else {
            panic!("expected one slot, got {:?}", flow.slots);
        };
        assert_eq!(slot.content, SlotContent::Note(" (edited)".into()));
        assert_eq!(slice(&flow, &slot.range), "\u{a0}\u{a0}\u{a0}");
        assert_partition(&flow);
    }

    #[test]
    fn pictures_fit_into_the_message_width() {
        let image = |size| InlineImage {
            mxc: "mxc://x/y".into(),
            emoticon: false,
            size,
        };
        assert_eq!(picture_size(&image(Some((100, 50)))), (100., Some(50.)));
        assert_eq!(picture_size(&image(Some((592, 400)))), (296., Some(200.)));
        assert_eq!(picture_size(&image(None)), (PICTURE_MAX_WIDTH, None));
        assert_eq!(
            picture_size(&image(Some((0, 10)))),
            (PICTURE_MAX_WIDTH, None)
        );
    }

    #[test]
    fn a_line_break_is_a_newline_in_the_flow() {
        let flow = flow_of("<p>one<br>two <b>three</b></p>");
        assert_eq!(flow.text, "one\ntwo three");
    }

    #[test]
    fn consecutive_code_runs_share_one_chip() {
        let flow = flow_of("<p><code>a<b>b</b>c</code></p>");
        assert_eq!(flow.boxes.len(), 1);
        assert_eq!(flow.text, format!("{PAD}abc{PAD}"));
        assert!(
            flow.parts
                .iter()
                .any(|part| part.look.bold && part.look.code)
        );
    }

    #[test]
    fn a_split_link_is_one_target() {
        let flow = flow_of("<p><a href=\"https://example.org\">one <b>two</b> three</a></p>");
        let [target] = flow.targets.as_slice() else {
            panic!("expected one target, got {:?}", flow.targets);
        };
        assert_eq!(slice(&flow, &target.range), "one two three");
    }

    #[test]
    fn mentions_show_the_member_name_and_know_whose_they_are() {
        let runs = runs_of(
            "<p>hi <a href=\"https://matrix.to/#/@ava:example.org\">@ava:example.org</a> and <a href=\"https://matrix.to/#/@noah:example.org\">Noah</a></p>",
        );
        let context = MentionContext {
            own_user: Some("@ava:example.org".into()),
            room: None,
            room_alias: None,
            label: Some(Rc::new(|mention| match mention {
                Mention::User(id) if id == "@ava:example.org" => Some("Ava Laurent".into()),
                _ => None,
            })),
        };
        let flow = flow_with(&runs, &context, &[]);
        assert_eq!(
            flow.text,
            format!("hi {PAD}@Ava Laurent{PAD} and {PAD}@Noah{PAD}")
        );
        let kinds: Vec<_> = flow.boxes.iter().map(|b| b.kind).collect();
        assert_eq!(kinds, [BoxKind::MentionOwn, BoxKind::Mention]);
        assert_eq!(
            flow.targets[0].action,
            Action::Mention(Mention::User("@ava:example.org".into()))
        );
        assert_partition(&flow);
    }

    #[test]
    fn mention_labels_fall_back_to_the_written_text_then_the_id() {
        let context = MentionContext::default();
        let user = Mention::User("@mia:example.org".into());
        assert_eq!(context.label_of(&user, "Mia C."), "@Mia C.");
        assert_eq!(context.label_of(&user, "@Mia"), "@Mia");
        assert_eq!(context.label_of(&user, "@mia:example.org"), "@mia");
        assert_eq!(context.label_of(&user, ""), "@mia");
        let room = Mention::Room("#lounge:example.org".into());
        assert_eq!(context.label_of(&room, "the lounge"), "the lounge");
        assert_eq!(context.label_of(&room, ""), "#lounge:example.org");
    }

    #[test]
    fn a_link_to_a_message_says_so() {
        let url = "https://matrix.to/#/!room:example.org/$event?via=example.org";
        let message = parse_matrix_link(url).expect("a link to a message");
        let unknown = MentionContext::default();
        assert_eq!(unknown.label_of(&message, "the plan"), "the plan");
        assert_eq!(unknown.label_of(&message, url), "Message in another room");
        let by_address = "matrix:r/lounge:example.org/e/event";
        assert_eq!(
            unknown.label_of(
                &parse_matrix_link(by_address).expect("a link to a message"),
                by_address
            ),
            "Message in #lounge:example.org"
        );
        let known = MentionContext {
            label: Some(Rc::new(|_: &Mention| Some("Lounge".to_owned()))),
            ..MentionContext::default()
        };
        assert_eq!(known.label_of(&message, "the plan"), "the plan");
        assert_eq!(known.label_of(&message, url), "Message in Lounge");
        // Written out, a link says less than the room.
        let room = parse_matrix_link("matrix:r/lounge:example.org").expect("a link to a room");
        assert_eq!(
            unknown.label_of(&room, "matrix:r/lounge:example.org"),
            "#lounge:example.org"
        );
    }

    #[test]
    fn the_room_being_read_is_an_own_mention() {
        let context = MentionContext {
            room: Some("!room:example.org".into()),
            room_alias: Some("#room:example.org".into()),
            ..MentionContext::default()
        };
        assert!(context.is_own(&Mention::Room("!room:example.org".into())));
        assert!(context.is_own(&Mention::Room("#room:example.org".into())));
        assert!(!context.is_own(&Mention::Room("#other:example.org".into())));
        assert!(!context.is_own(&Mention::Room("!other:example.org".into())));
        assert!(!context.is_own(&Mention::User("@ava:example.org".into())));
        let message = parse_matrix_link("https://matrix.to/#/!room:example.org/$event");
        assert!(!context.is_own(&message.expect("a link to a message")));
    }

    #[test]
    fn a_hidden_spoiler_keeps_its_text_and_can_be_revealed() {
        let runs = runs_of("<p>a <span data-mx-spoiler>secret <b>bits</b></span> b</p>");
        let hidden = flow_with(&runs, &MentionContext::default(), &[]);
        assert_eq!(hidden.text, format!("a {PAD}secret bits{PAD} b"));
        let inside = hidden.boxes[0].range.clone();
        for part in &hidden.parts {
            let within = part.range.start >= inside.start && part.range.end <= inside.end;
            assert_eq!(part.look.hidden, within, "{part:?}");
        }
        assert_eq!(hidden.targets.len(), 1);
        assert_eq!(hidden.targets[0].action, Action::Reveal(0));
        assert_eq!(hidden.boxes[0].kind, BoxKind::Spoiler);

        let shown = flow_with(&runs, &MentionContext::default(), &[0]);
        assert_eq!(shown.text, hidden.text);
        assert!(shown.parts.iter().all(|part| !part.look.hidden));
        assert!(shown.targets.is_empty(), "nothing left to click");
        assert_eq!(shown.boxes.len(), 1, "the box stays after the reveal");
    }

    fn copied(flow: &Flow) -> String {
        crate::rich_text::select::extract(&flow.text, &copy_edits(flow), 0..flow.text.len())
    }

    #[test]
    fn copying_gives_the_text_as_it_reads() {
        let mentions = MentionContext {
            label: Some(Rc::new(|_: &Mention| Some("Ava Lovelace".to_owned()))),
            ..MentionContext::default()
        };
        let runs = runs_of(
            "<p>hi <a href=\"https://matrix.to/#/@ava:x\">@ava:x</a>, see \
             <a href=\"https://example.org\">the <b>docs</b></a> and <code>a+b</code> \
             <span data-mx-spoiler>secret</span> <img data-mx-emoticon src=\"mxc://x/y\" alt=\":smile:\"></p>",
        );
        let hidden = flow_with(&runs, &mentions, &[]);
        // Mentions as their label, links as their text, chips without padding,
        // spoilers left out while hidden.
        assert_eq!(
            copied(&hidden),
            "hi @Ava Lovelace, see the docs and a+b  :smile:"
        );
        let shown = flow_with(&runs, &mentions, &[0]);
        assert_eq!(
            copied(&shown),
            "hi @Ava Lovelace, see the docs and a+b secret :smile:"
        );
    }

    #[test]
    fn a_link_that_is_shown_as_a_pill_is_copied_as_a_link() {
        let url = "https://matrix.to/#/!room:example.org/$event?via=example.org";
        let runs = match from_plain(&format!("see {url}, please")).blocks.remove(0) {
            Block::Paragraph(runs) => runs,
            other => panic!("expected a paragraph, got {other:?}"),
        };
        let flow = flow_with(&runs, &MentionContext::default(), &[]);
        assert_eq!(
            flow.text,
            format!("see {PAD}Message in another room{PAD}, please")
        );
        assert_eq!(copied(&flow), format!("see {url}, please"));
    }

    #[test]
    fn a_copied_note_is_left_out() {
        let note = InlineRun {
            text: " (edited)".to_owned(),
            style: crate::rich_text::RunStyle {
                muted: true,
                ..Default::default()
            },
            link: None,
            image: None,
        };
        let mut runs = runs_of("<p>text</p>");
        runs.push(note);
        assert_eq!(
            copied(&flow_with(&runs, &MentionContext::default(), &[])),
            "text"
        );
    }

    #[test]
    fn room_at_the_end_is_not_part_of_the_text() {
        let mut flow = flow_of("<p>see <b>you</b></p>");
        flow.leave_room("\u{a0}\u{a0}");
        assert_eq!(flow.text, "see you \u{a0}\u{a0}");
        assert_partition(&flow);
        let [slot] = flow.slots.as_slice() else {
            panic!("expected one slot");
        };
        // The space is where the line may end; the rest stays together.
        assert_eq!(slice(&flow, &slot.range), " \u{a0}\u{a0}");
        assert_eq!(copied(&flow), "see you");
    }

    #[test]
    fn spoilers_are_counted_in_order() {
        let runs =
            runs_of("<p><span data-mx-spoiler>one</span> and <span data-mx-spoiler>two</span></p>");
        let flow = flow_with(&runs, &MentionContext::default(), &[1]);
        assert_eq!(flow.targets.len(), 1);
        assert_eq!(flow.targets[0].action, Action::Reveal(0));
        assert_eq!(flow.boxes.len(), 2);
    }

    #[test]
    fn a_spoiler_is_not_split_by_links_inside_it() {
        let runs = runs_of(
            "<p><span data-mx-spoiler>see <a href=\"https://example.org\">here</a></span></p>",
        );
        let flow = flow_with(&runs, &MentionContext::default(), &[0]);
        assert_eq!(flow.boxes.len(), 1);
        assert_eq!(flow.text, format!("{PAD}see here{PAD}"));
        assert!(
            flow.targets
                .iter()
                .any(|t| matches!(t.action, Action::Url(_)))
        );
    }

    #[test]
    fn a_hidden_spoiler_shows_and_does_nothing_but_the_reveal() {
        let runs = runs_of(
            "<p><span data-mx-spoiler>see <a href=\"https://example.org\">here</a>, \
             <code>code</code> or <a href=\"https://matrix.to/#/@ava:example.org\">Ava</a></span></p>",
        );
        let spoiler = |flow: &Flow, covers| BoxSpan {
            range: 0..flow.text.len(),
            kind: BoxKind::Spoiler,
            covers,
        };
        let hidden = flow_with(&runs, &MentionContext::default(), &[]);
        assert_eq!(hidden.boxes, [spoiler(&hidden, true)]);
        let reveal = Target {
            range: 0..hidden.text.len(),
            action: Action::Reveal(0),
        };
        assert_eq!(hidden.targets, [reveal]);

        let shown = flow_with(&runs, &MentionContext::default(), &[0]);
        assert_eq!(shown.text, hidden.text, "nothing moves");
        assert_eq!(shown.boxes.len(), 3);
        assert!(shown.boxes.contains(&spoiler(&shown, false)));
        assert_eq!(shown.targets.len(), 2);
    }

    #[test]
    fn custom_emoji_reserve_room_inside_the_text() {
        let runs =
            runs_of("<p>go <img data-mx-emoticon src=\"mxc://s/party\" alt=\":party:\"> now</p>");
        let flow = flow_with(&runs, &MentionContext::default(), &[]);
        assert_eq!(flow.text, "go \u{a0}\u{a0}\u{a0} now");
        let [slot] = flow.slots.as_slice() else {
            panic!("expected one slot");
        };
        assert_eq!(slice(&flow, &slot.range), "\u{a0}\u{a0}\u{a0}");
        assert_eq!(slot.alt, ":party:");
        assert_partition(&flow);
    }

    #[test]
    fn a_custom_emoji_that_failed_to_load_shows_its_alt_text() {
        let runs =
            runs_of("<p>go <img data-mx-emoticon src=\"mxc://s/broken\" alt=\":party:\"> now</p>");
        let flow = flow_with(&runs, &MentionContext::default(), &[]);
        assert_eq!(flow.text, "go :party: now");
        assert!(flow.slots.is_empty());
    }

    #[test]
    fn only_web_links_go_to_the_browser() {
        assert!(is_web_link("https://example.org"));
        assert!(is_web_link("HTTP://example.org"));
        assert!(!is_web_link("mxc://server/id"));
        assert!(!is_web_link("javascript:alert(1)"));
    }

    #[test]
    fn pictures_split_a_paragraph_but_custom_emoji_do_not() {
        let runs = runs_of(
            "<p>a <img data-mx-emoticon src=\"mxc://s/e\" alt=\":e:\"> b <img src=\"mxc://s/p\" alt=\"pic\"> c</p>",
        );
        let pieces = split_pictures(&runs);
        assert!(matches!(
            pieces.as_slice(),
            [Piece::Flow(before), Piece::Picture(picture), Piece::Flow(after)]
                if before.len() == 3 && picture.text == "pic" && after.len() == 1
        ));
    }

    #[test]
    fn a_paragraph_without_pictures_is_one_flow() {
        let document = from_plain("just text");
        let Some(Block::Paragraph(runs)) = document.blocks.first() else {
            panic!("expected a paragraph");
        };
        assert!(matches!(split_pictures(runs).as_slice(), [Piece::Flow(all)] if all.len() == 1));
    }

    #[test]
    fn emoji_are_as_tall_as_text_and_pictures_are_capped() {
        let image = |size| InlineImage {
            mxc: "mxc://s/e".into(),
            emoticon: true,
            size,
        };
        let (w, h) = emoticon_size(&image(Some((64, 64))), 15.);
        assert!((h - 19.95).abs() < 0.01 && (w - h).abs() < 0.01);
        let (w, h) = emoticon_size(&image(Some((128, 64))), 15.);
        assert!((w - 2. * h).abs() < 0.01);
        let (w, _) = emoticon_size(&image(Some((1000, 10))), 15.);
        assert!(w <= 15. * 1.33 * 4. + 0.01);
    }

    #[test]
    fn spacers_match_the_width_within_half_a_narrow_space() {
        let units = [('A', 10.), ('B', 3.)];
        assert_eq!(spacer_for(23., &units), "AAB");
        assert_eq!(spacer_for(9., &units), "BBB");
        assert_eq!(spacer_for(0., &units), "");
        assert_eq!(spacer_for(1., &units), "");
        assert_eq!(spacer_for(2., &units), "B");
        for width in 0..100 {
            let spacer = spacer_for(width as f32, &units);
            let total: f32 = spacer
                .chars()
                .map(|c| if c == 'A' { 10. } else { 3. })
                .sum();
            assert!((total - width as f32).abs() <= 1.5, "{width}: {spacer}");
        }
    }

    #[test]
    fn unhovered_layout_borrows_the_original_parts() {
        let flow = flow_of(&"<b>猫</b><i>🌊</i>".repeat(256));
        assert_eq!(flow.parts.len(), 512);
        let parts = with_hover(&flow.parts, None);
        assert!(matches!(parts, Cow::Borrowed(_)));
        assert_eq!(parts.as_ptr(), flow.parts.as_ptr());
    }

    #[test]
    fn adjacent_links_group_by_address_across_unicode_styles() {
        let flow = flow_of(concat!(
            r#"<a href="https://a.org"><b>猫</b>🌊</a>"#,
            r#"<a href="https://b.org">β</a>"#,
        ));
        assert_eq!(flow.targets.len(), 2);
        assert_eq!(slice(&flow, &flow.targets[0].range), "猫🌊");
        assert_eq!(slice(&flow, &flow.targets[1].range), "β");
    }

    #[test]
    fn hovering_splits_parts_at_the_link_edges() {
        let parts = vec![Part {
            range: 0..10,
            look: Look::default(),
        }];
        let result = with_hover(&parts, Some(&(3..7)));
        assert_eq!(
            result
                .iter()
                .map(|p| (p.range.clone(), p.look.hovered))
                .collect::<Vec<_>>(),
            vec![(0..3, false), (3..7, true), (7..10, false)]
        );
        let across = vec![
            Part {
                range: 0..4,
                look: Look::default(),
            },
            Part {
                range: 4..8,
                look: Look {
                    bold: true,
                    ..Look::default()
                },
            },
        ];
        let result = with_hover(&across, Some(&(2..6)));
        assert_eq!(result.len(), 4);
        assert!(result[1].look.hovered && result[2].look.hovered && result[2].look.bold);
    }

    #[test]
    fn revealed_keys_round_trip_per_paragraph() {
        let mut revealed = HashSet::new();
        revealed.insert(reveal_key("3", 0));
        revealed.insert(reveal_key("3", 2));
        revealed.insert(reveal_key("30", 1));
        let ordinals = revealed_ordinals(&revealed, "3");
        assert_eq!(ordinals, HashSet::from([0, 2]));
    }

    fn mono(text: &str, start: usize, row: usize) -> VisualLine {
        VisualLine {
            range: start..start + text.len(),
            row,
        }
    }

    #[test]
    fn a_range_is_cut_into_one_segment_per_visual_line() {
        // "hello wor" / "ld again" laid out in ten-pixel cells.
        let lines = [mono("hello wor", 0, 0), mono("ld again", 9, 1)];
        let x_of = |line: &VisualLine, index: usize| (index - line.range.start) as f32 * 10.;
        let cut = segments(&(6..11), &lines, &x_of);
        assert_eq!(
            cut,
            vec![
                Segment {
                    row: 0,
                    x: 60.,
                    width: 30.,
                    first: true,
                    last: false
                },
                Segment {
                    row: 1,
                    x: 0.,
                    width: 20.,
                    first: false,
                    last: true
                },
            ]
        );
        let inside = segments(&(1..4), &lines, &x_of);
        assert_eq!(
            inside,
            vec![Segment {
                row: 0,
                x: 10.,
                width: 30.,
                first: true,
                last: true
            }]
        );
        assert!(segments(&(20..25), &lines, &x_of).is_empty());
    }
}
