//! Single-line text field with IME, selection, clipboard, undo, a blinking
//! cursor, a context menu and password masking.
//!
//! Built on GPUI's `EntityInputHandler`, following GPUI's `input` example.

mod layout;
mod pills;

use std::cell::RefCell;
use std::collections::HashSet;
use std::ops::Range;
use std::rc::Rc;

use gpui::{
    Action, App, Bounds, ClipboardEntry, ClipboardItem, ContentMask, Context, CursorStyle,
    DispatchPhase, Div, ElementId, ElementInputHandler, Entity, EntityInputHandler, EventEmitter,
    FocusHandle, Focusable, GlobalElementId, KeyBinding, LayoutId, LongPressEvent, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, PaintQuad, Pixels, Point, ShapedLine,
    SharedString, Style, Subscription, TextInputAction, TextInputConfiguration, TextRun,
    TouchPhase, UTF16Selection, UnderlineStyle, Window, actions, anchored, deferred, div, fill,
    point, prelude::*, px, relative, size,
};
use unicode_segmentation::UnicodeSegmentation as _;

use super::blink::{BlinkCursor, caret_shown, should_blink};
use super::context_menu::ContextMenu;
use super::focus::{self, FocusNext, FocusPrev};
use super::keys_label;
use super::undo::{EditKind, UndoStack};
use super::{ClipboardPaste, too_long_to_paste};
use crate::native::{self, FieldKind};
use crate::rich_text::word_range;
use crate::spelling;
use crate::theme::{ActiveTheme, fs};
use diddy_i18n::t;
use layout::TextLayout;

pub(super) const CONTEXT: &str = "TextInput";
const MASK: char = '•';

actions!(
    text_input,
    [
        Backspace,
        Delete,
        DeleteWordLeft,
        DeleteWordRight,
        Left,
        Right,
        WordLeft,
        WordRight,
        SelectLeft,
        SelectRight,
        SelectWordLeft,
        SelectWordRight,
        SelectAll,
        Home,
        End,
        SelectToHome,
        SelectToEnd,
        TextStart,
        TextEnd,
        SelectToTextStart,
        SelectToTextEnd,
        DeleteToLineStart,
        Paste,
        Cut,
        Copy,
        Undo,
        Redo,
        Cancel,
        MoveUp,
        MoveDown,
        SelectUp,
        SelectDown,
        Enter,
        ShiftEnter,
        SecondaryEnter,
        ShowCharacterPalette,
    ]
);

pub(super) fn bind_keys(cx: &mut App) {
    let c = Some(CONTEXT);
    cx.bind_keys([
        KeyBinding::new("backspace", Backspace, c),
        KeyBinding::new("shift-backspace", Backspace, c),
        KeyBinding::new("delete", Delete, c),
        KeyBinding::new("left", Left, c),
        KeyBinding::new("right", Right, c),
        KeyBinding::new("shift-left", SelectLeft, c),
        KeyBinding::new("shift-right", SelectRight, c),
        KeyBinding::new("home", Home, c),
        KeyBinding::new("end", End, c),
        KeyBinding::new("shift-home", SelectToHome, c),
        KeyBinding::new("shift-end", SelectToEnd, c),
        KeyBinding::new("enter", Enter, c),
        KeyBinding::new("shift-enter", ShiftEnter, c),
        KeyBinding::new("escape", Cancel, c),
        KeyBinding::new("up", MoveUp, c),
        KeyBinding::new("down", MoveDown, c),
        KeyBinding::new("shift-up", SelectUp, c),
        KeyBinding::new("shift-down", SelectDown, c),
    ]);

    // When an action has several bindings, the last one is shown in menus.

    #[cfg(target_os = "macos")]
    cx.bind_keys([
        KeyBinding::new("cmd-enter", SecondaryEnter, c),
        KeyBinding::new("cmd-a", SelectAll, c),
        KeyBinding::new("cmd-c", Copy, c),
        KeyBinding::new("cmd-x", Cut, c),
        KeyBinding::new("cmd-v", Paste, c),
        KeyBinding::new("cmd-z", Undo, c),
        KeyBinding::new("cmd-shift-z", Redo, c),
        KeyBinding::new("alt-left", WordLeft, c),
        KeyBinding::new("alt-right", WordRight, c),
        KeyBinding::new("alt-shift-left", SelectWordLeft, c),
        KeyBinding::new("alt-shift-right", SelectWordRight, c),
        KeyBinding::new("alt-backspace", DeleteWordLeft, c),
        KeyBinding::new("alt-delete", DeleteWordRight, c),
        KeyBinding::new("cmd-left", Home, c),
        KeyBinding::new("cmd-right", End, c),
        KeyBinding::new("cmd-shift-left", SelectToHome, c),
        KeyBinding::new("cmd-shift-right", SelectToEnd, c),
        KeyBinding::new("cmd-up", TextStart, c),
        KeyBinding::new("cmd-down", TextEnd, c),
        KeyBinding::new("cmd-shift-up", SelectToTextStart, c),
        KeyBinding::new("cmd-shift-down", SelectToTextEnd, c),
        KeyBinding::new("cmd-backspace", DeleteToLineStart, c),
        KeyBinding::new("ctrl-a", Home, c),
        KeyBinding::new("ctrl-e", End, c),
        KeyBinding::new("ctrl-cmd-space", ShowCharacterPalette, c),
    ]);

    #[cfg(not(target_os = "macos"))]
    cx.bind_keys([
        KeyBinding::new("ctrl-enter", SecondaryEnter, c),
        KeyBinding::new("ctrl-a", SelectAll, c),
        KeyBinding::new("ctrl-insert", Copy, c),
        KeyBinding::new("ctrl-c", Copy, c),
        KeyBinding::new("shift-delete", Cut, c),
        KeyBinding::new("ctrl-x", Cut, c),
        KeyBinding::new("shift-insert", Paste, c),
        KeyBinding::new("ctrl-v", Paste, c),
        KeyBinding::new("ctrl-y", Redo, c),
        KeyBinding::new("ctrl-shift-z", Redo, c),
        KeyBinding::new("ctrl-z", Undo, c),
        KeyBinding::new("ctrl-left", WordLeft, c),
        KeyBinding::new("ctrl-right", WordRight, c),
        KeyBinding::new("ctrl-shift-left", SelectWordLeft, c),
        KeyBinding::new("ctrl-shift-right", SelectWordRight, c),
        KeyBinding::new("ctrl-backspace", DeleteWordLeft, c),
        KeyBinding::new("ctrl-delete", DeleteWordRight, c),
        KeyBinding::new("ctrl-home", TextStart, c),
        KeyBinding::new("ctrl-end", TextEnd, c),
        KeyBinding::new("ctrl-shift-home", SelectToTextStart, c),
        KeyBinding::new("ctrl-shift-end", SelectToTextEnd, c),
    ]);
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InputEvent {
    /// The user edited the text.
    Change,
    PressEnter {
        shift: bool,
        /// Cmd+Enter on macOS, Ctrl+Enter elsewhere: sends even where Enter
        /// makes a new line (Settings → Chat → "Enter Starts a New Line").
        secondary: bool,
    },
    /// Up arrow in a single-line field, or at the start of the text of a
    /// multi-line one. Owners can use it, e.g. to edit the last message. Still
    /// reaches parents.
    PressUp,
    /// Down arrow, Tab: only while [intercepting](TextInput::set_intercept).
    PressDown,
    PressTab,
    /// Escape, when no context menu was open to close. Still reaches parents.
    PressEscape,
    /// Paste found pictures or files on the clipboard, or a text too long for a
    /// message, on an input that
    /// [accepts attachments](TextInput::accepts_attachments). Nothing was
    /// inserted; the owner decides what to do and can insert the text itself.
    PasteAttachments(ClipboardPaste),
}

/// Whether the clipboard holds a picture or files.
fn holds_attachments(item: &ClipboardItem) -> bool {
    item.entries.iter().any(|entry| {
        matches!(
            entry,
            ClipboardEntry::Image(_) | ClipboardEntry::ExternalPaths(_)
        )
    })
}

/// What a press of the left button takes, and a drag then extends by.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Unit {
    Char,
    Word,
    /// Between two line breaks, however often it wraps.
    Line,
    /// The whole text, of a field that has one line or shows only bullets.
    All,
}

/// The left button is held down since a press in the field.
#[derive(Clone, Debug)]
struct Drag {
    unit: Unit,
    /// What the press took: it stays selected.
    anchor: Range<usize>,
    /// The text `anchor` is in.
    content_version: u64,
}

fn unit_of_click(clicks: usize, masked: bool, multiline: bool) -> Unit {
    match clicks {
        0 | 1 => Unit::Char,
        // A masked field doesn't reveal where its words are.
        2 if !masked => Unit::Word,
        2 => Unit::All,
        _ if multiline => Unit::Line,
        _ => Unit::All,
    }
}

fn unit_at(text: &str, unit: Unit, offset: usize) -> Range<usize> {
    match unit {
        Unit::Char => offset..offset,
        Unit::Word => word_range(text, offset),
        Unit::Line => {
            let start = text[..offset].rfind('\n').map_or(0, |i| i + 1);
            let end = text[offset..].find('\n').map_or(text.len(), |i| offset + i);
            start..end
        }
        Unit::All => 0..text.len(),
    }
}

/// The selection of a drag to `offset`: what the press took and the unit there,
/// both whole. Also whether the cursor is at its start.
fn dragged(text: &str, unit: Unit, anchor: &Range<usize>, offset: usize) -> (Range<usize>, bool) {
    let at = unit_at(text, unit, offset);
    (
        anchor.start.min(at.start)..anchor.end.max(at.end),
        at.start < anchor.start,
    )
}

/// Whether Up with no row above goes to the start of the text. Only from there
/// is the key the owner's. Without a layout nobody knows where the rows are.
fn up_goes_to_start(laid_out: bool, cursor: usize) -> bool {
    laid_out && cursor > 0
}

pub struct TextInput {
    focus_handle: FocusHandle,
    content: SharedString,
    /// Monotonic counter bumped whenever `content` changes, for O(1) cache keys.
    content_version: u64,
    placeholder: SharedString,
    masked: bool,
    /// No border, background or padding: the input sits inside another surface.
    bare: bool,
    /// Text size in px; `None` keeps the default small size.
    text_size: Option<f32>,
    /// Paste hands pictures and files to the owner instead of ignoring them.
    accepts_attachments: bool,
    /// Byte offsets into `content`.
    selected_range: Range<usize>,
    selection_reversed: bool,
    /// IME composition, byte offsets into `content`.
    marked_range: Option<Range<usize>>,
    drag: Option<Drag>,
    /// From the last paint, for mouse and IME hit testing.
    last_layout: Option<Painted<ShapedLine>>,
    last_bounds: Option<Bounds<Pixels>>,
    /// How far the text is scrolled left to keep the cursor visible.
    scroll_x: Pixels,
    /// Line breaks allowed; the field grows to half the window, then scrolls.
    multiline: bool,
    /// The text can be selected and copied but not changed, and no caret is
    /// drawn: for text the user reads, such as an event's source.
    read_only: bool,
    /// How far a multi-line field is scrolled up.
    scroll_y: Pixels,
    /// Scroll to the cursor on the next paint.
    follow_cursor: bool,
    /// Up, Down and Tab are reported instead of moving the cursor, for an
    /// autocomplete menu the owner shows.
    intercept: bool,
    /// Horizontal position kept while moving up and down over short rows.
    goal_x: Option<Pixels>,
    /// From the last paint of a multi-line field.
    last_multi: Option<Painted<Rc<TextLayout>>>,
    /// Cached shaped multiline layout reused across `request_layout`,
    /// `prepaint`, and cursor-blink redraws while text, runs, width, and
    /// typography stay unchanged.
    multi_layout_cache: RefCell<Option<MultiLayoutCache>>,
    /// Cached shaped single-line layout reused across cursor-blink redraws.
    single_layout_cache: RefCell<Option<SingleLayoutCache>>,
    /// Cached `TextRun` list reused across `request_layout`, `prepaint`, and
    /// cursor-blink redraws.
    runs_cache: RefCell<Option<RunsCache>>,
    /// Stretches drawn as chips and edited as one unit, set by the owner.
    pills: Vec<Range<usize>>,
    undo: UndoStack<Snapshot>,
    /// Whether the last typed text was whitespace, to undo word by word.
    typed_whitespace: bool,
    /// See [`Self::typed`].
    typed: bool,
    blink: Entity<BlinkCursor>,
    /// Open context menu, at this window position.
    context_menu: Option<Point<Pixels>>,
    /// A finger rests on the text and takes the cursor along; lifted, it asks for the menu.
    pressed: bool,
    /// Misspelled words get a wavy underline and suggestions on right-click.
    spell_check: bool,
    /// What is typed here, for the keyboard of a phone.
    kind: FieldKind,
    /// The last spell check, reused while text and word lists stay.
    spelling_cache: RefCell<Option<SpellingCache>>,
    /// The misspelled word the open context menu is for.
    spelling_menu: Option<SpellingMenu>,
    /// Bumped on every right-click spelling suggestion request so stale
    /// background answers are ignored.
    spelling_menu_seq: u64,
    _subscriptions: [Subscription; 4],
}

/// What undo restores.
#[derive(Clone, Debug)]
struct Snapshot {
    content: SharedString,
    selected_range: Range<usize>,
    selection_reversed: bool,
}

/// Validate the first keyboard request before recording undo. Later requests
/// edit the preedit text, which may still overlap the old pill coordinates.
fn prepare_mark(
    before: Snapshot,
    pills: &[Range<usize>],
    asked: Option<Range<usize>>,
    text: &str,
    marked: &mut Option<Range<usize>>,
    undo: &mut UndoStack<Snapshot>,
) -> Option<Range<usize>> {
    let range = if let Some(active) = marked.as_ref() {
        asked.unwrap_or_else(|| active.clone())
    } else {
        let range = match asked {
            Some(range) => pills::keyboard_edit(pills, range, text.is_empty())?,
            None if before.selected_range.is_empty() => {
                pills::keyboard_edit(pills, before.selected_range.clone(), text.is_empty())?
            }
            // As in edit(), typing over a user selection replaces whole pills.
            None => {
                let selection = &before.selected_range;
                pills::snap(pills, selection.start, false)..pills::snap(pills, selection.end, true)
            }
        };
        undo.record(before, EditKind::Atomic);
        range
    };
    *marked = (!text.is_empty()).then(|| range.start..range.start + text.len());
    Some(range)
}

const UNDO_STEPS: usize = 100;

struct MultiLayoutCache {
    placeholder: bool,
    text: SharedString,
    runs: Rc<Vec<TextRun>>,
    width: Pixels,
    font_size: Pixels,
    line_height: Pixels,
    layout: Rc<TextLayout>,
}

struct SingleLayoutCache {
    text: SharedString,
    runs: Rc<Vec<TextRun>>,
    font_size: Pixels,
    line: ShapedLine,
}

struct RunsCache {
    content_version: u64,
    masked: bool,
    placeholder: SharedString,
    marked_range: Option<Range<usize>>,
    pills: Vec<Range<usize>>,
    misspelled: Rc<Vec<Range<usize>>>,
    font: gpui::Font,
    color: gpui::Hsla,
    placeholder_color: gpui::Hsla,
    danger_color: gpui::Hsla,
    text: SharedString,
    runs: Rc<Vec<TextRun>>,
}

/// Above this many uncached words (e.g. pasting a long message), check them on
/// a background thread so the UI thread never stalls.
const SYNC_SPELL_WORD_LIMIT: usize = 16;

struct PendingSpellCheck {
    checker: spelling::Checker,
    words: Vec<String>,
}

struct SpellingCache {
    /// `None` once background results arrived and need to be folded into
    /// `all_misspelled` on the next read.
    content_version: Option<u64>,
    generation: u64,
    /// Word touching the caret that was skipped while typing; moving the caret
    /// off its end invalidates the cached list so it gets checked.
    skipped_cursor_word: Option<Range<usize>>,
    /// All misspelled ranges in `content`, independent of cursor position so
    /// moving the cursor never re-tokenizes or re-queries the memo.
    all_misspelled: Rc<Vec<Range<usize>>>,
    /// The answers for the words checked so far, so that a keystroke looks up
    /// only the word that changed.
    memo: diddy_spell::WordMemo,
}

enum SpellingSuggestions {
    Loading,
    Ready(Vec<String>),
}

/// A right-click on a misspelled word: the word's byte range and up to five
/// replacements (loaded in the background).
struct SpellingMenu {
    range: Range<usize>,
    word: String,
    suggestions: SpellingSuggestions,
    seq: u64,
}

impl EventEmitter<InputEvent> for TextInput {}

impl TextInput {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus_handle = cx.focus_handle().tab_stop(true);
        let blink = cx.new(BlinkCursor::new);
        let _subscriptions = [
            cx.observe(&blink, |_, _, cx| cx.notify()),
            cx.on_focus(&focus_handle, window, |this, window, cx| {
                if should_blink(true, window.is_window_active(), this.read_only) {
                    this.blink.update(cx, |blink, cx| blink.start(cx));
                }
            }),
            cx.on_blur(&focus_handle, window, |this, _, cx| {
                this.blink.update(cx, |blink, cx| blink.stop(cx));
                this.undo.close_group();
                this.context_menu = None;
                cx.notify();
            }),
            // An inactive window keeps no timer running and shows no cursor,
            // so a focused field doesn't repaint the window twice a second
            // while the app is in the background (#533).
            cx.observe_window_activation(window, |this, window, cx| {
                let blinks = should_blink(
                    this.focus_handle.is_focused(window),
                    window.is_window_active(),
                    this.read_only,
                );
                this.blink.update(cx, |blink, cx| {
                    if blinks {
                        blink.start(cx)
                    } else {
                        blink.stop(cx)
                    }
                });
                cx.notify();
            }),
        ];
        Self {
            focus_handle,
            content: SharedString::default(),
            content_version: 0,
            placeholder: SharedString::default(),
            masked: false,
            bare: false,
            text_size: None,
            accepts_attachments: false,
            selected_range: 0..0,
            selection_reversed: false,
            marked_range: None,
            drag: None,
            last_layout: None,
            last_bounds: None,
            scroll_x: px(0.),
            multiline: false,
            scroll_y: px(0.),
            follow_cursor: false,
            read_only: false,
            intercept: false,
            goal_x: None,
            last_multi: None,
            multi_layout_cache: RefCell::new(None),
            single_layout_cache: RefCell::new(None),
            runs_cache: RefCell::new(None),
            pills: Vec::new(),
            undo: UndoStack::new(UNDO_STEPS),
            typed_whitespace: false,
            typed: false,
            blink,
            context_menu: None,
            pressed: false,
            spell_check: false,
            kind: FieldKind::default(),
            spelling_cache: RefCell::new(None),
            spelling_menu: None,
            spelling_menu_seq: 0,
            _subscriptions,
        }
    }

    pub fn placeholder(mut self, placeholder: impl Into<SharedString>) -> Self {
        self.placeholder = placeholder.into();
        self
    }

    /// Changes what an empty field says.
    pub fn set_placeholder(
        &mut self,
        placeholder: impl Into<SharedString>,
        cx: &mut Context<Self>,
    ) {
        let placeholder = placeholder.into();
        if self.placeholder != placeholder {
            self.placeholder = placeholder;
            cx.notify();
        }
    }

    pub fn default_value(mut self, value: impl Into<SharedString>) -> Self {
        self.content = value.into();
        self.content_version = self.content_version.wrapping_add(1);
        self.selected_range = self.content.len()..self.content.len();
        self
    }

    /// Draws only the text, for use inside a composer or a row that provides the fill.
    pub fn bare(mut self, bare: bool) -> Self {
        self.bare = bare;
        self
    }

    pub fn spell_check(mut self, spell_check: bool) -> Self {
        self.spell_check = spell_check;
        self
    }

    /// What is typed here: which keyboard a phone shows, whether it corrects and capitalises,
    /// and what its password manager offers.
    pub fn kind(mut self, kind: FieldKind) -> Self {
        self.kind = kind;
        self
    }

    pub fn text_size(mut self, size: f32) -> Self {
        self.text_size = Some(size);
        self
    }

    pub fn multiline(mut self, multiline: bool) -> Self {
        self.multiline = multiline;
        self
    }

    /// Lets the text be selected and copied but not changed.
    pub fn read_only(mut self, read_only: bool) -> Self {
        self.read_only = read_only;
        self
    }

    fn is_multiline(&self) -> bool {
        self.multiline && !self.masked
    }

    /// Returns a cached multiline [`TextLayout`] when text, runs, width, and
    /// typography match, avoiding redundant shaping across `request_layout`,
    /// `prepaint`, and cursor-blink redraws.
    fn shaped_multiline(
        &self,
        text: SharedString,
        font_size: Pixels,
        runs: &Rc<Vec<TextRun>>,
        width: Pixels,
        line_height: Pixels,
        window: &mut Window,
    ) -> Rc<TextLayout> {
        let placeholder = self.content.is_empty();
        if let Some(cached) = self.multi_layout_cache.borrow().as_ref()
            && cached.placeholder == placeholder
            && cached.width == width
            && cached.font_size == font_size
            && cached.line_height == line_height
            && cached.text == text
            && (Rc::ptr_eq(&cached.runs, runs) || *cached.runs == **runs)
        {
            return cached.layout.clone();
        }
        let (display, styles) = self.fitted(text.clone(), runs, font_size, width, window);
        let layout = Rc::new(TextLayout::shape(
            display,
            font_size,
            &styles,
            width,
            line_height,
            window,
        ));
        *self.multi_layout_cache.borrow_mut() = Some(MultiLayoutCache {
            placeholder,
            text,
            runs: runs.clone(),
            width,
            font_size,
            line_height,
            layout: layout.clone(),
        });
        layout
    }

    /// A placeholder that is wider than the input ends in "…", where a wrapped
    /// one would make the empty input higher and a clipped one looks whole.
    /// Typed text stays as it is.
    fn fitted(
        &self,
        text: SharedString,
        runs: &Rc<Vec<TextRun>>,
        font_size: Pixels,
        width: Pixels,
        window: &mut Window,
    ) -> (SharedString, Rc<Vec<TextRun>>) {
        let Some(run) = runs.first().filter(|_| self.content.is_empty()) else {
            return (text, runs.clone());
        };
        let text = if text.contains(['\n', '\r']) {
            single_line(&text).into()
        } else {
            text
        };
        let mut style = run.clone();
        let cut = fit_placeholder(&text, |candidate| {
            style.len = candidate.len();
            window
                .text_system()
                .shape_line(
                    candidate.to_owned().into(),
                    font_size,
                    std::slice::from_ref(&style),
                    None,
                )
                .width
                <= width
        });
        if cut.is_none() && run.len == text.len() {
            return (text, runs.clone());
        }
        let display = cut.map(SharedString::from).unwrap_or(text);
        style.len = display.len();
        (display, Rc::new(vec![style]))
    }

    /// Returns a cached single-line [`ShapedLine`] across cursor-blink redraws.
    fn shaped_single_line(
        &self,
        text: SharedString,
        font_size: Pixels,
        runs: &Rc<Vec<TextRun>>,
        window: &mut Window,
    ) -> ShapedLine {
        if let Some(cached) = self.single_layout_cache.borrow().as_ref()
            && cached.font_size == font_size
            && cached.text == text
            && (Rc::ptr_eq(&cached.runs, runs) || *cached.runs == **runs)
        {
            return cached.line.clone();
        }
        let line = window
            .text_system()
            .shape_line(text.clone(), font_size, runs, None);
        *self.single_layout_cache.borrow_mut() = Some(SingleLayoutCache {
            text,
            runs: runs.clone(),
            font_size,
            line: line.clone(),
        });
        line
    }

    /// Whether the text is shown as bullets.
    pub fn is_masked(&self) -> bool {
        self.masked
    }

    /// Flips the bullets, for the eye button of a password field.
    pub fn toggle_masked(&mut self, cx: &mut Context<Self>) {
        self.masked = !self.masked;
        cx.notify();
    }

    /// Shows a bullet per character and keeps the text off the clipboard.
    pub fn masked(mut self, masked: bool) -> Self {
        self.masked = masked;
        self
    }

    /// Reports pastes of pictures and files as [`InputEvent::PasteAttachments`].
    pub fn accepts_attachments(mut self, accepts: bool) -> Self {
        self.accepts_attachments = accepts;
        self
    }

    pub fn value(&self) -> &str {
        &self.content
    }

    /// Monotonic counter bumped whenever the text content changes.
    pub fn content_version(&self) -> u64 {
        self.content_version
    }

    /// Whether the last change was made with the keys, letter by letter or by
    /// deleting. Otherwise the text came in one piece: pasted, picked, or back
    /// with undo.
    pub fn typed(&self) -> bool {
        self.typed
    }

    /// Replaces the text without emitting [`InputEvent::Change`], and forgets
    /// the undo history.
    pub fn set_value(
        &mut self,
        value: impl Into<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.content = value.into();
        self.content_version = self.content_version.wrapping_add(1);
        self.selected_range = self.content.len()..self.content.len();
        self.selection_reversed = false;
        self.marked_range = None;
        self.undo.clear();
        window.notify_text_input_changed(&self.focus_handle);
        self.activity(window, cx);
        cx.notify();
    }

    /// While set, Up, Down and Tab emit events instead of moving the cursor
    /// or the focus (see [`InputEvent::PressDown`]).
    pub fn set_intercept(&mut self, intercept: bool) {
        self.intercept = intercept;
    }

    /// The cursor as a byte offset.
    pub fn cursor(&self) -> usize {
        self.cursor_offset()
    }

    /// Draws these stretches (byte offsets, in order) as chips. Backspace and
    /// Delete remove one whole, and the cursor does not stop inside one.
    pub fn set_pills(&mut self, pills: Vec<Range<usize>>, cx: &mut Context<Self>) {
        if self.pills != pills {
            self.pills = pills;
            cx.notify();
        }
    }

    /// The selection as byte offsets; empty at the cursor if nothing is selected.
    pub fn selection(&self) -> Range<usize> {
        self.selected_range.clone()
    }

    /// Selects `range` (byte offsets on character boundaries).
    pub fn select_range(
        &mut self,
        range: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let len = self.content.len();
        let range = range.start.min(len)..range.end.min(len);
        self.selected_range = range;
        self.selection_reversed = false;
        self.goal_x = None;
        self.undo.close_group();
        window.notify_text_selection_changed(&self.focus_handle);
        self.activity(window, cx);
        cx.notify();
    }

    /// Replaces `range` with `text` as one undo step and puts the cursor after it.
    pub fn replace_range(
        &mut self,
        range: Range<usize>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.edit(range, text, EditKind::Atomic, window, cx);
    }

    /// Takes over what the system's field in this one's place holds, with its selection in UTF-16
    /// units.
    pub(crate) fn take_typed(
        &mut self,
        text: &str,
        selection: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.content.as_ref() != text {
            self.replace_range(0..self.content.len(), text, window, cx);
        }
        let selection = self.range_from_utf16(&selection);
        if self.selected_range != selection {
            self.select_range(selection, window, cx);
        }
    }

    /// Inserts `text` at the cursor, replacing the selection, as one undo step.
    pub fn insert(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let range = self.selected_range.clone();
        self.edit(range, text, EditKind::Atomic, window, cx);
    }

    /// Pastes the clipboard, as Ctrl/⌘+V in the field does.
    pub fn paste_clipboard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.paste(&Paste, window, cx);
    }

    fn cursor_offset(&self) -> usize {
        if self.selection_reversed {
            self.selected_range.start
        } else {
            self.selected_range.end
        }
    }

    fn move_to(&mut self, offset: usize, window: &mut Window, cx: &mut Context<Self>) {
        let offset = pills::movement(&self.pills, self.cursor_offset(), offset);
        self.select_range(offset..offset, window, cx);
    }

    fn select_to(&mut self, offset: usize, window: &mut Window, cx: &mut Context<Self>) {
        let offset = pills::movement(&self.pills, self.cursor_offset(), offset);
        if self.selection_reversed {
            self.selected_range.start = offset;
        } else {
            self.selected_range.end = offset;
        }
        if self.selected_range.end < self.selected_range.start {
            self.selection_reversed = !self.selection_reversed;
            self.selected_range = self.selected_range.end..self.selected_range.start;
        }
        self.goal_x = None;
        self.undo.close_group();
        window.notify_text_selection_changed(&self.focus_handle);
        self.activity(window, cx);
        cx.notify();
    }

    /// Keeps the cursor visible while the user is doing something.
    fn activity(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.follow_cursor = true;
        if should_blink(
            self.focus_handle.is_focused(window),
            window.is_window_active(),
            self.read_only,
        ) {
            self.blink.update(cx, |blink, cx| blink.start(cx));
        }
    }

    fn snapshot(&self) -> Snapshot {
        Snapshot {
            content: self.content.clone(),
            selected_range: self.selected_range.clone(),
            selection_reversed: self.selection_reversed,
        }
    }

    fn restore(&mut self, snapshot: Snapshot, window: &mut Window, cx: &mut Context<Self>) {
        self.typed = false;
        self.content = snapshot.content;
        self.content_version = self.content_version.wrapping_add(1);
        self.selected_range = snapshot.selected_range;
        self.selection_reversed = snapshot.selection_reversed;
        self.marked_range = None;
        window.notify_text_input_changed(&self.focus_handle);
        self.activity(window, cx);
        cx.emit(InputEvent::Change);
        cx.notify();
    }

    /// Replaces `range` with `text` as one undoable edit.
    fn edit(
        &mut self,
        range: Range<usize>,
        text: &str,
        kind: EditKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.read_only || (range.is_empty() && text.is_empty()) {
            return;
        }
        let range = if range.is_empty() {
            range
        } else {
            pills::snap(&self.pills, range.start, false)..pills::snap(&self.pills, range.end, true)
        };
        self.typed = kind != EditKind::Atomic || text.is_empty();
        if kind == EditKind::Typing {
            // Typing over a selection, or the first space after a word,
            // starts a new undo step.
            let whitespace = !text.is_empty() && text.chars().all(char::is_whitespace);
            if !self.selected_range.is_empty() || (whitespace && !self.typed_whitespace) {
                self.undo.close_group();
            }
            self.typed_whitespace = whitespace;
        }
        self.undo.record(self.snapshot(), kind);
        self.apply_edit(range, text, window, cx);
    }

    /// Replaces `range` with `text` and puts the cursor after it.
    fn apply_edit(
        &mut self,
        range: Range<usize>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = if self.is_multiline() {
            text.replace("\r\n", "\n").replace('\r', "\n")
        } else {
            single_line(text)
        };
        self.splice(range.clone(), &text);
        let cursor = range.start + text.len();
        self.selected_range = cursor..cursor;
        self.selection_reversed = false;
        self.marked_range = None;
        self.goal_x = None;
        window.notify_text_input_changed(&self.focus_handle);
        self.activity(window, cx);
        cx.emit(InputEvent::Change);
        cx.notify();
    }

    /// The selection, or the range from the cursor to `offset` if nothing is
    /// selected, with the edit kind to record for deleting it.
    fn deletion(&self, offset: usize, kind: EditKind) -> (Range<usize>, EditKind) {
        if self.selected_range.is_empty() {
            let cursor = self.cursor_offset();
            (cursor.min(offset)..cursor.max(offset), kind)
        } else {
            (self.selected_range.clone(), EditKind::Atomic)
        }
    }

    /// A masked field doesn't reveal where its words are.
    fn word_start_before(&self, offset: usize) -> usize {
        if self.masked {
            0
        } else {
            word_start_before(&self.content, offset)
        }
    }

    fn word_end_after(&self, offset: usize) -> usize {
        if self.masked {
            self.content.len()
        } else {
            word_end_after(&self.content, offset)
        }
    }

    fn left(&mut self, _: &Left, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            let offset = grapheme_before(&self.content, self.cursor_offset());
            self.move_to(offset, window, cx);
        } else {
            self.move_to(self.selected_range.start, window, cx);
        }
    }

    fn right(&mut self, _: &Right, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            let offset = grapheme_after(&self.content, self.cursor_offset());
            self.move_to(offset, window, cx);
        } else {
            self.move_to(self.selected_range.end, window, cx);
        }
    }

    fn word_left(&mut self, _: &WordLeft, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.word_start_before(self.cursor_offset()), window, cx);
    }

    fn word_right(&mut self, _: &WordRight, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.word_end_after(self.cursor_offset()), window, cx);
    }

    fn select_left(&mut self, _: &SelectLeft, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(
            grapheme_before(&self.content, self.cursor_offset()),
            window,
            cx,
        );
    }

    fn select_right(&mut self, _: &SelectRight, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(
            grapheme_after(&self.content, self.cursor_offset()),
            window,
            cx,
        );
    }

    fn select_word_left(
        &mut self,
        _: &SelectWordLeft,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_to(self.word_start_before(self.cursor_offset()), window, cx);
    }

    fn select_word_right(
        &mut self,
        _: &SelectWordRight,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_to(self.word_end_after(self.cursor_offset()), window, cx);
    }

    fn select_all(&mut self, _: &SelectAll, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, window, cx);
        self.select_to(self.content.len(), window, cx);
    }

    /// The rows of a multi-line field, as the text wraps on screen.
    fn rows(&self) -> Option<&Rc<TextLayout>> {
        // An empty field has the layout of its placeholder.
        self.current_multi()
            .filter(|_| self.is_multiline() && !self.content.is_empty())
    }

    /// Start of the row the cursor is in; of the whole text if single-line.
    /// Until the text is laid out, of the line.
    fn line_start(&self, offset: usize) -> usize {
        if let Some(rows) = self.rows() {
            rows.row_edge(offset, false, &self.content)
        } else if self.is_multiline() {
            self.content[..offset].rfind('\n').map_or(0, |i| i + 1)
        } else {
            0
        }
    }

    fn line_end(&self, offset: usize) -> usize {
        if let Some(rows) = self.rows() {
            rows.row_edge(offset, true, &self.content)
        } else if self.is_multiline() {
            self.content[offset..]
                .find('\n')
                .map_or(self.content.len(), |i| offset + i)
        } else {
            self.content.len()
        }
    }

    fn home(&mut self, _: &Home, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.line_start(self.cursor_offset()), window, cx);
    }

    fn end(&mut self, _: &End, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.line_end(self.cursor_offset()), window, cx);
    }

    fn select_to_home(&mut self, _: &SelectToHome, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.line_start(self.cursor_offset()), window, cx);
    }

    fn select_to_end(&mut self, _: &SelectToEnd, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.line_end(self.cursor_offset()), window, cx);
    }

    fn text_start(&mut self, _: &TextStart, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, window, cx);
    }

    fn text_end(&mut self, _: &TextEnd, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.content.len(), window, cx);
    }

    fn select_to_text_start(
        &mut self,
        _: &SelectToTextStart,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_to(0, window, cx);
    }

    fn select_to_text_end(
        &mut self,
        _: &SelectToTextEnd,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_to(self.content.len(), window, cx);
    }

    /// Deletes back to the start of the row, or from there one character.
    fn delete_to_line_start(
        &mut self,
        _: &DeleteToLineStart,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let cursor = self.cursor_offset();
        let mut start = self.line_start(cursor);
        if start == cursor {
            start = grapheme_before(&self.content, cursor);
        }
        let (range, kind) = self.deletion(start, EditKind::Atomic);
        self.edit(range, "", kind, window, cx);
    }

    fn backspace(&mut self, _: &Backspace, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty()
            && let Some(pill) = pills::deletion_before(&self.pills, self.cursor_offset())
        {
            self.edit(pill, "", EditKind::Atomic, window, cx);
            return;
        }
        let offset = grapheme_before(&self.content, self.cursor_offset());
        let (range, kind) = self.deletion(offset, EditKind::Backspace);
        self.edit(range, "", kind, window, cx);
    }

    fn delete(&mut self, _: &Delete, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty()
            && let Some(pill) = pills::deletion_after(&self.pills, self.cursor_offset())
        {
            self.edit(pill, "", EditKind::Atomic, window, cx);
            return;
        }
        let offset = grapheme_after(&self.content, self.cursor_offset());
        let (range, kind) = self.deletion(offset, EditKind::Delete);
        self.edit(range, "", kind, window, cx);
    }

    fn delete_word_left(
        &mut self,
        _: &DeleteWordLeft,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let offset = self.word_start_before(self.cursor_offset());
        let (range, kind) = self.deletion(offset, EditKind::Atomic);
        self.edit(range, "", kind, window, cx);
    }

    fn delete_word_right(
        &mut self,
        _: &DeleteWordRight,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let offset = self.word_end_after(self.cursor_offset());
        let (range, kind) = self.deletion(offset, EditKind::Atomic);
        self.edit(range, "", kind, window, cx);
    }

    fn can_copy(&self) -> bool {
        !self.masked && !self.selected_range.is_empty()
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        if self.can_copy() {
            let text = self.content[self.selected_range.clone()].to_string();
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    fn cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        if self.can_copy() {
            let range = self.selected_range.clone();
            cx.write_to_clipboard(ClipboardItem::new_string(
                self.content[range.clone()].to_string(),
            ));
            self.edit(range, "", EditKind::Atomic, window, cx);
        }
    }

    #[cfg(not(target_family = "wasm"))]
    fn paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        let item = cx.read_from_clipboard();
        self.paste_item(item, window, cx);
    }

    /// In a browser the clipboard can only be read later (the web client
    /// builds this file too).
    #[cfg(target_family = "wasm")]
    fn paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        let read = cx.read_from_clipboard_async();
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(item) = read.await {
                let _ = this.update_in(cx, |this, window, cx| this.paste_item(item, window, cx));
            }
        })
        .detach();
    }

    fn paste_item(
        &mut self,
        item: Option<ClipboardItem>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(item) = item else { return };
        if self.accepts_attachments && holds_attachments(&item) {
            cx.emit(InputEvent::PasteAttachments(item.into()));
            return;
        }
        if let Some(text) = item.text() {
            self.paste_text(text, window, cx);
        }
    }

    fn paste_text(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.accepts_attachments && too_long_to_paste(&text) {
            cx.emit(InputEvent::PasteAttachments(ClipboardPaste::Text(Some(
                text,
            ))));
            return;
        }
        self.insert(&text, window, cx);
    }

    fn undo(&mut self, _: &Undo, window: &mut Window, cx: &mut Context<Self>) {
        if self.read_only {
            return;
        }
        if let Some(snapshot) = self.undo.undo(self.snapshot()) {
            self.restore(snapshot, window, cx);
        }
    }

    fn redo(&mut self, _: &Redo, window: &mut Window, cx: &mut Context<Self>) {
        if self.read_only {
            return;
        }
        if let Some(snapshot) = self.undo.redo(self.snapshot()) {
            self.restore(snapshot, window, cx);
        }
    }

    /// Closes the context menu; otherwise lets Escape reach the parent.
    fn cancel(&mut self, _: &Cancel, _: &mut Window, cx: &mut Context<Self>) {
        if self.context_menu.take().is_some() {
            cx.notify();
        } else {
            cx.emit(InputEvent::PressEscape);
            cx.propagate();
        }
    }

    fn current_multi(&self) -> Option<&Rc<TextLayout>> {
        self.last_multi.as_ref()?.current(self.content_version)
    }

    fn current_line(&self) -> Option<&ShapedLine> {
        self.last_layout.as_ref()?.current(self.content_version)
    }

    /// The offset one row above or below the cursor, if there is one.
    fn vertical_target(&mut self, up: bool) -> Option<usize> {
        let layout = self.current_multi()?.clone();
        let cursor = self.cursor_offset();
        let goal = match self.goal_x {
            Some(goal) => goal,
            None => layout.point_for_offset(cursor).x,
        };
        self.goal_x = Some(goal);
        layout.move_vertically(cursor, up, goal, &self.content)
    }

    fn move_up(&mut self, _: &MoveUp, window: &mut Window, cx: &mut Context<Self>) {
        if self.intercept {
            cx.emit(InputEvent::PressUp);
            return;
        }
        if self.is_multiline() {
            if let Some(offset) = self.vertical_target(true) {
                let goal = self.goal_x;
                self.move_to(offset, window, cx);
                self.goal_x = goal;
                return;
            }
            // On the first row: nothing above.
            self.goal_x = None;
            if up_goes_to_start(self.current_multi().is_some(), self.cursor_offset()) {
                self.move_to(0, window, cx);
                return;
            }
        }
        cx.emit(InputEvent::PressUp);
        cx.propagate();
    }

    fn move_down(&mut self, _: &MoveDown, window: &mut Window, cx: &mut Context<Self>) {
        if self.intercept {
            cx.emit(InputEvent::PressDown);
            return;
        }
        if !self.is_multiline() {
            cx.propagate();
            return;
        }
        match self.vertical_target(false) {
            Some(offset) => {
                let goal = self.goal_x;
                self.move_to(offset, window, cx);
                self.goal_x = goal;
            }
            None => {
                self.goal_x = None;
                self.move_to(self.content.len(), window, cx);
            }
        }
    }

    fn select_up(&mut self, _: &SelectUp, window: &mut Window, cx: &mut Context<Self>) {
        if !self.is_multiline() {
            return;
        }
        let offset = self.vertical_target(true).unwrap_or(0);
        let goal = self.goal_x;
        self.select_to(offset, window, cx);
        self.goal_x = goal;
    }

    fn select_down(&mut self, _: &SelectDown, window: &mut Window, cx: &mut Context<Self>) {
        if !self.is_multiline() {
            return;
        }
        let offset = self.vertical_target(false).unwrap_or(self.content.len());
        let goal = self.goal_x;
        self.select_to(offset, window, cx);
        self.goal_x = goal;
    }

    fn enter(&mut self, _: &Enter, _: &mut Window, cx: &mut Context<Self>) {
        self.press_enter(cx);
    }

    pub(crate) fn press_enter(&mut self, cx: &mut Context<Self>) {
        cx.emit(InputEvent::PressEnter {
            shift: false,
            secondary: false,
        });
    }

    fn secondary_enter(&mut self, _: &SecondaryEnter, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(InputEvent::PressEnter {
            shift: false,
            secondary: true,
        });
    }

    /// A line break in a multi-line field; the owner hears of it as a shifted
    /// Enter otherwise.
    fn shift_enter(&mut self, _: &ShiftEnter, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_multiline() {
            self.insert("\n", window, cx);
        } else {
            cx.emit(InputEvent::PressEnter {
                shift: true,
                secondary: false,
            });
        }
    }

    fn focus_next(&mut self, _: &FocusNext, window: &mut Window, cx: &mut Context<Self>) {
        if self.intercept {
            cx.emit(InputEvent::PressTab);
            return;
        }
        focus::leave_field(true, window, cx);
    }

    fn focus_prev(&mut self, _: &FocusPrev, window: &mut Window, cx: &mut Context<Self>) {
        focus::leave_field(false, window, cx);
    }

    fn show_character_palette(
        &mut self,
        _: &ShowCharacterPalette,
        window: &mut Window,
        _: &mut Context<Self>,
    ) {
        window.show_character_palette();
    }

    fn on_scroll_wheel(
        &mut self,
        event: &gpui::ScrollEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(layout) = self.current_multi().filter(|_| self.is_multiline()) else {
            return;
        };
        let Some(bounds) = self.last_bounds else {
            return;
        };
        let line_height = layout.line_height();
        let delta = event.delta.pixel_delta(line_height).y;
        let max = (layout.height() - bounds.size.height).max(px(0.));
        let scroll_y = (self.scroll_y - delta).clamp(px(0.), max);
        if scroll_y != self.scroll_y {
            self.scroll_y = scroll_y;
            cx.stop_propagation();
            cx.notify();
        }
        let _ = window;
    }

    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus_handle, cx);
        window.request_virtual_keyboard();
        let offset = self.index_for_position(event.position);
        let (unit, anchor) = if event.modifiers.shift {
            self.select_to(offset, window, cx);
            // The other end stays where it is.
            let fixed = if self.selection_reversed {
                self.selected_range.end
            } else {
                self.selected_range.start
            };
            (Unit::Char, fixed..fixed)
        } else {
            match unit_of_click(event.click_count, self.masked, self.is_multiline()) {
                Unit::Char => {
                    self.move_to(offset, window, cx);
                    let cursor = self.cursor_offset();
                    (Unit::Char, cursor..cursor)
                }
                unit => {
                    let anchor = unit_at(&self.content, unit, offset);
                    self.select_span(anchor.clone(), false, window, cx);
                    (unit, anchor)
                }
            }
        };
        self.drag = Some(Drag {
            unit,
            anchor,
            content_version: self.content_version,
        });
    }

    /// Selects what a press or a drag covers, widened to whole pills, with the
    /// cursor at its start if `reversed`.
    fn select_span(
        &mut self,
        range: Range<usize>,
        reversed: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = if range.is_empty() {
            range
        } else {
            pills::snap(&self.pills, range.start, false)..pills::snap(&self.pills, range.end, true)
        };
        self.select_range(range, window, cx);
        self.selection_reversed = reversed;
    }

    /// The pointer moved during a drag, anywhere in the window.
    fn on_drag(&mut self, event: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        if !event.dragging() {
            // The button was let go where we did not see it.
            self.end_drag(cx);
            return;
        }
        let Some(drag) = self
            .drag
            .clone()
            .filter(|drag| drag.content_version == self.content_version)
        else {
            return;
        };
        let mut position = event.position;
        // One line has nothing above or below: only how far along counts.
        if let Some(bounds) = self.last_bounds
            && !self.is_multiline()
        {
            position.y = bounds.center().y;
        }
        let offset = self.index_for_position(position);
        let (range, reversed) = dragged(&self.content, drag.unit, &drag.anchor, offset);
        self.select_span(range, reversed, window, cx);
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.end_drag(cx);
    }

    /// What was selected with the mouse can be pasted with its middle button,
    /// as usual on X11 and Wayland.
    fn end_drag(&mut self, cx: &mut Context<Self>) {
        if self.drag.take().is_some() {
            self.offer_primary(cx);
        }
    }

    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    fn offer_primary(&self, cx: &mut Context<Self>) {
        if self.can_copy() {
            let text = self.content[self.selected_range.clone()].to_string();
            cx.write_to_primary(ClipboardItem::new_string(text));
        }
    }

    /// Other systems have no selection of their own to paste from.
    #[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
    fn offer_primary(&self, _: &mut Context<Self>) {}

    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    fn on_middle_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = cx.read_from_primary().and_then(|item| item.text());
        let Some(text) = text.filter(|text| !self.read_only && !text.is_empty()) else {
            return;
        };
        window.focus(&self.focus_handle, cx);
        let offset = self.index_for_position(event.position);
        self.move_to(offset, window, cx);
        self.paste_text(text, window, cx);
        cx.stop_propagation();
    }

    /// A finger held on the text puts the cursor where it is, or keeps what it selected, and
    /// moves the cursor along; once it is lifted the menu for the text opens.
    fn on_long_press(
        &mut self,
        event: &LongPressEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let offset = self.index_for_position(event.position);
        match event.phase {
            TouchPhase::Started => {
                self.pressed = true;
                self.context_menu = None;
                window.focus(&self.focus_handle, cx);
                if !self.read_only {
                    window.request_virtual_keyboard();
                }
                let selected = &self.selected_range;
                if selected.is_empty() || !(selected.start..=selected.end).contains(&offset) {
                    self.move_to(offset, window, cx);
                }
                native::haptic(native::Haptic::Selection, cx);
            }
            TouchPhase::Moved => {
                // The finger covers the text it is on.
                self.move_to(offset, window, cx)
            }
            TouchPhase::Ended => {
                self.pressed = false;
                self.open_edit_menu(event.position, cx);
            }
            TouchPhase::Cancelled => self.pressed = false,
        }
        cx.notify();
    }

    /// What one can do with the text now: cut, copy, paste, select a word, select everything.
    fn edits(&self, cx: &App) -> [bool; 5] {
        let can_paste = cfg!(target_family = "wasm")
            || cx.read_from_clipboard().is_some_and(|item| {
                item.text().is_some_and(|text| !text.is_empty())
                    || (self.accepts_attachments && holds_attachments(&item))
            });
        let all = self.selected_range == (0..self.content.len());
        [
            !self.read_only && self.can_copy(),
            self.can_copy(),
            !self.read_only && can_paste,
            !self.content.is_empty() && !self.masked && self.selected_range.is_empty(),
            !self.content.is_empty() && !all,
        ]
    }

    /// The menu over the text of a phone: the system's where there is one, or else a bar like it.
    fn open_edit_menu(&mut self, at: Point<Pixels>, cx: &mut Context<Self>) {
        match (native::native(cx), self.last_bounds) {
            (Some(native), Some(field)) => {
                (native.edit_menu)(native::EditMenu { at, field });
            }
            _ => self.context_menu = Some(at),
        }
        cx.notify();
    }

    fn select_word(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let end = self.word_end_after(self.word_start_before(self.cursor_offset()));
        self.move_to(self.word_start_before(end), window, cx);
        self.select_to(end, window, cx);
    }

    fn render_edit_bar(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        type Run = fn(&mut TextInput, &mut Window, &mut Context<TextInput>);
        let field = self.last_bounds?;
        let theme = cx.theme().clone();
        let edits: [(&'static str, Run, bool); 5] = [
            (
                t!("Cut"),
                |this, window, cx| this.cut(&Cut, window, cx),
                false,
            ),
            (
                t!("Copy"),
                |this, window, cx| this.copy(&Copy, window, cx),
                false,
            ),
            (
                t!("Paste"),
                |this, window, cx| this.paste(&Paste, window, cx),
                false,
            ),
            (t!("Select"), Self::select_word, true),
            (
                t!("Select all"),
                |this, window, cx| this.select_all(&SelectAll, window, cx),
                true,
            ),
        ];
        let items: Vec<_> = edits
            .into_iter()
            .zip(self.edits(cx))
            .filter(|(_, possible)| *possible)
            .enumerate()
            .map(|(ix, ((label, run, again), _))| {
                super::h_flex()
                    .id(("edit", ix))
                    .relative()
                    .h_full()
                    .px(px(13.))
                    .when(ix > 0, |el| el.border_l_1().border_color(theme.border))
                    .child(label)
                    .child(super::press::press_mark(&theme))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        run(this, window, cx);
                        // What was selected just now can be cut or copied.
                        if !again {
                            this.context_menu = None;
                        }
                        cx.notify();
                    }))
            })
            .collect();
        if items.is_empty() {
            return None;
        }
        let bar = super::h_flex()
            .h(px(40.))
            .rounded(px(12.))
            .overflow_hidden()
            .occlude()
            .bg(theme.menu)
            .border_1()
            .border_color(theme.rim)
            .shadow(theme.shadow_2())
            .text_size(px(14.))
            .line_height(px(18.))
            .text_color(theme.foreground)
            .whitespace_nowrap()
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.context_menu = None;
                cx.notify();
            }))
            .children(items);
        Some(
            deferred(
                anchored()
                    .anchor(gpui::Anchor::BottomLeft)
                    .position(field.origin - point(px(0.), px(10.)))
                    .snap_to_window_with_margin(px(8.))
                    .child(bar),
            )
            .with_priority(4)
            .into_any_element(),
        )
    }

    fn on_right_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus_handle, cx);
        // Keep a selection the click landed in, so t!("Copy") copies it.
        let offset = self.index_for_position(event.position);
        let in_selection = !self.selected_range.is_empty()
            && self.selected_range.start <= offset
            && offset <= self.selected_range.end;
        let (misspelled, pending) = self.misspelled(cx);
        if let Some(pending) = pending {
            spawn_spell_check(&cx.entity(), pending, cx);
        }
        self.spelling_menu = diddy_spell::word_at(&misspelled, offset).and_then(|range| {
            let checker = spelling::checker(cx)?;
            let word = self.content[range.clone()].to_string();
            self.spelling_menu_seq = self.spelling_menu_seq.wrapping_add(1);
            let seq = self.spelling_menu_seq;
            let speller = checker.speller;
            let lookup_word = word.clone();
            let task = cx.background_spawn(async move { speller.suggestions(&lookup_word) });
            cx.spawn(async move |this, cx| {
                let suggestions = task.await;
                let _ = this.update(cx, |this, cx| {
                    if let Some(menu) = &mut this.spelling_menu
                        && menu.seq == seq
                    {
                        menu.suggestions = SpellingSuggestions::Ready(suggestions);
                        cx.notify();
                    }
                });
            })
            .detach();
            Some(SpellingMenu {
                range,
                word,
                suggestions: SpellingSuggestions::Loading,
                seq,
            })
        });
        if let Some(range) = self.spelling_menu.as_ref().map(|menu| menu.range.clone()) {
            self.move_to(range.start, window, cx);
            self.select_to(range.end, window, cx);
        } else if !in_selection {
            self.move_to(offset, window, cx);
        }
        self.context_menu = Some(event.position);
        cx.stop_propagation();
        cx.notify();
    }

    fn render_context_menu(
        &self,
        position: Point<Pixels>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> ContextMenu {
        // A browser cannot say what is on the clipboard without reading it.
        let [_, _, can_paste, _, _] = self.edits(cx);
        let keys = |action: &dyn Action| shortcut(action, &self.focus_handle, window, cx);
        let this = cx.entity().downgrade();
        let mut menu = ContextMenu::new(position, move |_, cx| {
            let _ = this.update(cx, |this, cx| {
                this.context_menu = None;
                cx.notify();
            });
        });
        if let Some(spelling) = &self.spelling_menu {
            match &spelling.suggestions {
                SpellingSuggestions::Loading => {
                    menu = menu.item(t!("Loading suggestions…"), None, true, |_, _, _| {});
                }
                SpellingSuggestions::Ready(suggestions) => {
                    for suggestion in suggestions {
                        let (range, word, suggestion) = (
                            spelling.range.clone(),
                            spelling.word.clone(),
                            suggestion.clone(),
                        );
                        menu = menu.item(
                            suggestion.clone(),
                            None,
                            false,
                            cx.listener(move |this, _, window, cx| {
                                // Only if the word is still where the menu found it.
                                if this.content.get(range.clone()) == Some(word.as_str()) {
                                    this.replace_range(range.clone(), &suggestion, window, cx);
                                }
                            }),
                        );
                    }
                    if suggestions.is_empty() {
                        menu = menu.item(t!("No suggestions"), None, true, |_, _, _| {});
                    }
                }
            }
            let word = spelling.word.clone();
            menu = menu
                .item(t!("Add to dictionary"), None, false, move |_, _, cx| {
                    spelling::add_word(&word, cx)
                })
                .separator();
        }
        menu.item(
            t!("Undo"),
            keys(&Undo),
            self.read_only || !self.undo.can_undo(),
            cx.listener(|this, _, window, cx| this.undo(&Undo, window, cx)),
        )
        .item(
            t!("Redo"),
            keys(&Redo),
            self.read_only || !self.undo.can_redo(),
            cx.listener(|this, _, window, cx| this.redo(&Redo, window, cx)),
        )
        .separator()
        .item(
            t!("Cut"),
            keys(&Cut),
            self.read_only || !self.can_copy(),
            cx.listener(|this, _, window, cx| this.cut(&Cut, window, cx)),
        )
        .item(
            t!("Copy"),
            keys(&Copy),
            !self.can_copy(),
            cx.listener(|this, _, window, cx| this.copy(&Copy, window, cx)),
        )
        .item(
            t!("Paste"),
            keys(&Paste),
            !can_paste,
            cx.listener(|this, _, window, cx| this.paste(&Paste, window, cx)),
        )
        .separator()
        .item(
            t!("Select all"),
            keys(&SelectAll),
            self.content.is_empty(),
            cx.listener(|this, _, window, cx| this.select_all(&SelectAll, window, cx)),
        )
    }

    /// Byte offset into `content` closest to a window position.
    fn index_for_position(&self, position: Point<Pixels>) -> usize {
        let Some(bounds) = self.last_bounds else {
            return 0;
        };
        if self.content.is_empty() {
            return 0;
        }
        if let Some(layout) = self.current_multi().filter(|_| self.is_multiline()) {
            let local = point(
                position.x - bounds.left(),
                position.y - bounds.top() + self.scroll_y,
            );
            return layout.offset_for_point(local, &self.content);
        }
        let Some(line) = self.current_line() else {
            return 0;
        };
        if position.y < bounds.top() {
            return 0;
        }
        if position.y > bounds.bottom() {
            return self.content.len();
        }
        let display = line.closest_index_for_x(position.x - bounds.left() + self.scroll_x);
        self.content_offset(display)
    }

    fn display_text(&self) -> SharedString {
        if self.masked {
            std::iter::repeat_n(MASK, self.content.chars().count())
                .collect::<String>()
                .into()
        } else {
            self.content.clone()
        }
    }

    fn display_offset(&self, offset: usize) -> usize {
        if self.masked {
            masked_offset(&self.content, offset)
        } else {
            offset
        }
    }

    fn content_offset(&self, offset: usize) -> usize {
        if self.masked {
            unmasked_offset(&self.content, offset)
        } else {
            offset
        }
    }

    fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        utf8_to_utf16(&self.content, range.start)..utf8_to_utf16(&self.content, range.end)
    }

    fn range_from_utf16(&self, range: &Range<usize>) -> Range<usize> {
        utf16_to_utf8(&self.content, range.start)..utf16_to_utf8(&self.content, range.end)
    }

    fn splice(&mut self, range: Range<usize>, text: &str) {
        let mut content = String::with_capacity(self.content.len() + text.len());
        content.push_str(&self.content[..range.start]);
        content.push_str(text);
        content.push_str(&self.content[range.end..]);
        self.content = content.into();
        self.content_version = self.content_version.wrapping_add(1);
    }
}

impl EntityInputHandler for TextInput {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.range_from_utf16(&range_utf16);
        actual_range.replace(self.range_to_utf16(&range));
        Some(self.content[range].to_string())
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.range_to_utf16(&self.selected_range),
            reversed: self.selection_reversed,
        })
    }

    fn set_selected_text_range(
        &mut self,
        range_utf16: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_range(self.range_from_utf16(&range_utf16), window, cx);
    }

    fn accepts_text_input(&self, _: &mut Window, _: &mut Context<Self>) -> bool {
        !self.read_only
    }

    fn text_input_configuration(
        &mut self,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> TextInputConfiguration {
        keyboard(self.kind, self.is_multiline(), self.masked)
    }

    fn paste(&mut self, item: ClipboardItem, window: &mut Window, cx: &mut Context<Self>) {
        self.paste_item(Some(item), window, cx);
    }

    fn text_length_utf16(&mut self, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        Some(self.content.encode_utf16().count())
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked_range
            .as_ref()
            .map(|range| self.range_to_utf16(range))
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.marked_range = None;
        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.read_only {
            return;
        }
        if new_text == "\n" && !self.is_multiline() {
            // The return key of an on-screen keyboard is no key press, only text.
            cx.emit(InputEvent::PressEnter {
                shift: false,
                secondary: false,
            });
            return;
        }
        let asked = range_utf16.map(|range| self.range_from_utf16(&range));
        let asked = match asked {
            Some(range) if self.marked_range.is_none() => {
                let Some(range) = pills::keyboard_edit(&self.pills, range, new_text.is_empty())
                else {
                    return;
                };
                Some(range)
            }
            asked => asked,
        };
        let range = asked
            .or(self.marked_range.clone())
            .unwrap_or(self.selected_range.clone());
        if self.marked_range.is_some() {
            // Committing an IME composition: recorded when it started.
            self.apply_edit(range, new_text, window, cx);
        } else {
            self.edit(range, new_text, EditKind::Typing, window, cx);
        }
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.read_only {
            return;
        }
        let Some(range) = prepare_mark(
            self.snapshot(),
            &self.pills,
            range_utf16.map(|range| self.range_from_utf16(&range)),
            new_text,
            &mut self.marked_range,
            &mut self.undo,
        ) else {
            return;
        };
        self.typed = true;
        self.splice(range.clone(), new_text);

        let start_utf16 = utf8_to_utf16(&self.content, range.start);
        let len_utf16 = new_text.encode_utf16().count();
        self.selected_range = match new_selected_range_utf16 {
            Some(selected) => self.range_from_utf16(
                &(start_utf16 + selected.start.min(len_utf16)
                    ..start_utf16 + selected.end.min(len_utf16)),
            ),
            None => {
                let cursor = range.start + new_text.len();
                cursor..cursor
            }
        };
        self.selection_reversed = false;
        window.notify_text_input_changed(&self.focus_handle);
        self.activity(window, cx);
        cx.emit(InputEvent::Change);
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let range = self.range_from_utf16(&range_utf16);
        if let Some(layout) = self.current_multi().filter(|_| self.is_multiline()) {
            let origin = layout::text_origin(bounds.origin, self.scroll_y);
            if range.is_empty() {
                return Some(Bounds::new(
                    origin + layout.point_for_offset(range.start),
                    size(px(1.), layout.line_height()),
                ));
            }
            // IME candidate windows anchor to the first selected row.
            return layout
                .selection_rects(range, self.content.len(), origin)
                .next();
        }
        let line = self.current_line()?;
        let x =
            |offset| bounds.left() + line.x_for_index(self.display_offset(offset)) - self.scroll_x;
        Some(Bounds::from_corners(
            point(x(range.start), bounds.top()),
            point(x(range.end), bounds.bottom()),
        ))
    }

    fn selection_bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<Bounds<Pixels>> {
        if let Some(layout) = self.current_multi().filter(|_| self.is_multiline()) {
            let range = self.range_from_utf16(&range_utf16);
            if !range.is_empty() {
                let origin = layout::text_origin(bounds.origin, self.scroll_y);
                return layout
                    .selection_rects(range, self.content.len(), origin)
                    .collect();
            }
        }
        self.bounds_for_range(range_utf16, bounds, window, cx)
            .into_iter()
            .collect()
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        let local = self.last_bounds?.localize(&point)?;
        if let Some(layout) = self.current_multi().filter(|_| self.is_multiline()) {
            let local = gpui::point(local.x, local.y + self.scroll_y);
            let offset = layout.offset_for_point(local, &self.content);
            return Some(utf8_to_utf16(&self.content, offset));
        }
        let line = self.current_line()?;
        let display = line.closest_index_for_x(local.x + self.scroll_x);
        Some(utf8_to_utf16(&self.content, self.content_offset(display)))
    }
}

impl Focusable for TextInput {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for TextInput {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The dictionaries load with the first text that asks for them
        // (#594), not at start: a session that never types never parses
        // them. A restored draft counts as typed, and so does turning
        // "Spell Checking" on later. An unchanged draft whose underlines are
        // already cached does not force unloaded dictionaries back into RAM.
        let cursor = self.selected_range.is_empty().then(|| self.cursor_offset());
        let cached = self.spelling_cache.borrow().as_ref().is_some_and(|cache| {
            cache.content_version == Some(self.content_version)
                && still_skipped(cache.skipped_cursor_word.as_ref(), cursor)
                && (spelling::current_generation(cx) == Some(cache.generation)
                    || spelling::reloading(cx) == Some(cache.generation))
        });
        if !cached
            && checks_spelling(self.spell_check, self.masked, &self.content)
            && native::native(cx).is_none()
        {
            spelling::ensure_dictionaries(cx);
        }
        let menu = self.context_menu.and_then(|position| {
            if crate::state::on_phone(cx) {
                self.render_edit_bar(cx)
            } else {
                Some(
                    self.render_context_menu(position, window, cx)
                        .into_any_element(),
                )
            }
        });
        let theme = cx.theme();
        let multiline = self.is_multiline();
        div()
            .key_context(CONTEXT)
            .track_focus(&self.focus_handle)
            .cursor(CursorStyle::IBeam)
            .on_action(cx.listener(Self::backspace))
            .on_action(cx.listener(Self::delete))
            .on_action(cx.listener(Self::delete_word_left))
            .on_action(cx.listener(Self::delete_word_right))
            .on_action(cx.listener(Self::left))
            .on_action(cx.listener(Self::right))
            .on_action(cx.listener(Self::word_left))
            .on_action(cx.listener(Self::word_right))
            .on_action(cx.listener(Self::select_left))
            .on_action(cx.listener(Self::select_right))
            .on_action(cx.listener(Self::select_word_left))
            .on_action(cx.listener(Self::select_word_right))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::home))
            .on_action(cx.listener(Self::end))
            .on_action(cx.listener(Self::select_to_home))
            .on_action(cx.listener(Self::select_to_end))
            .on_action(cx.listener(Self::text_start))
            .on_action(cx.listener(Self::text_end))
            .on_action(cx.listener(Self::select_to_text_start))
            .on_action(cx.listener(Self::select_to_text_end))
            .on_action(cx.listener(Self::delete_to_line_start))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::cut))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::undo))
            .on_action(cx.listener(Self::redo))
            .on_action(cx.listener(Self::cancel))
            .on_action(cx.listener(Self::move_up))
            .on_action(cx.listener(Self::move_down))
            .on_action(cx.listener(Self::select_up))
            .on_action(cx.listener(Self::select_down))
            .on_action(cx.listener(Self::enter))
            .on_action(cx.listener(Self::shift_enter))
            .on_action(cx.listener(Self::secondary_enter))
            .on_action(cx.listener(Self::focus_next))
            .on_action(cx.listener(Self::focus_prev))
            .on_action(cx.listener(Self::show_character_palette))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .map(|el| middle_click_pastes(el, cx))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::on_right_mouse_down))
            .on_scroll(cx.listener(Self::on_scroll_wheel))
            .flex()
            .w_full()
            .when(!multiline, |el| el.items_center())
            .when(multiline, |el| el.items_start())
            .when(!self.bare, |el| {
                el.px_3()
                    .rounded_md()
                    .border_1()
                    .border_color(theme.input_border)
                    .bg(theme.input_background)
                    .focus(|style| style.border_color(theme.ring))
                    .when(!multiline, |el| el.h(fs(36.)))
                    .when(multiline, |el| el.min_h(fs(36.)).py(px(7.)))
                    .when(crate::state::on_phone(cx), |el| {
                        el.min_h(px(crate::phone_model::TOUCH_TARGET))
                            .rounded(px(12.))
                    })
            })
            .when(self.bare, |el| {
                el.when(!multiline, |el| el.h(fs(48.)))
                    // One line is as high as a finger needs on a phone.
                    .when(multiline, |el| {
                        el.py(px(if crate::state::on_phone(cx) { 9. } else { 13. }))
                    })
            })
            .map(|el| match self.text_size {
                Some(size) => el.text_size(fs(size)),
                None if !self.bare && !multiline && crate::state::on_phone(cx) => {
                    el.text_size(fs(16.))
                }
                None => el.text_sm(),
            })
            .when(multiline, |el| {
                el.line_height(fs((self.text_size.unwrap_or(14.) * 1.5).round()))
            })
            .child(TextElement { input: cx.entity() })
            .children(menu)
    }
}

#[cfg(any(target_os = "linux", target_os = "freebsd"))]
fn middle_click_pastes(el: Div, cx: &Context<TextInput>) -> Div {
    el.on_mouse_down(
        MouseButton::Middle,
        cx.listener(TextInput::on_middle_mouse_down),
    )
}

#[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
fn middle_click_pastes(el: Div, _: &Context<TextInput>) -> Div {
    el
}

struct TextElement {
    input: Entity<TextInput>,
}

/// Offsets belong to the text shaped during prepaint. An edit can arrive
/// before the next frame, even when the new text has the same byte length.
struct Painted<T> {
    content_version: u64,
    layout: T,
}

impl<T> Painted<T> {
    fn current(&self, content_version: u64) -> Option<&T> {
        (self.content_version == content_version).then_some(&self.layout)
    }
}

struct PrepaintState {
    content_version: u64,
    single: Option<ShapedLine>,
    multi: Option<Rc<TextLayout>>,
    origin: Point<Pixels>,
    cursor: Option<PaintQuad>,
    selections: Vec<PaintQuad>,
    pills: Vec<PaintQuad>,
}

impl TextInput {
    /// The text to draw and the runs that style it: the placeholder while empty,
    /// the composition underlined, misspelled words with a red wavy line.
    /// Cached across `request_layout`, `prepaint`, and cursor-blink redraws.
    fn text_runs(
        &self,
        style: &gpui::TextStyle,
        placeholder_color: gpui::Hsla,
        cx: &App,
    ) -> (SharedString, Rc<Vec<TextRun>>, Option<PendingSpellCheck>) {
        let (misspelled, pending) = self.misspelled(cx);
        let font = style.font();
        let color = style.color;
        let danger_color = cx.theme().danger;
        if let Some(cached) = self.runs_cache.borrow().as_ref()
            && cached.content_version == self.content_version
            && cached.masked == self.masked
            && cached.placeholder == self.placeholder
            && cached.marked_range == self.marked_range
            && cached.pills == self.pills
            && (Rc::ptr_eq(&cached.misspelled, &misspelled) || *cached.misspelled == *misspelled)
            && cached.font == font
            && cached.color == color
            && cached.placeholder_color == placeholder_color
            && cached.danger_color == danger_color
        {
            return (cached.text.clone(), cached.runs.clone(), pending);
        }

        let (text, text_color) = if self.content.is_empty() {
            (self.placeholder.clone(), placeholder_color)
        } else {
            (self.display_text(), color)
        };
        let run = TextRun {
            len: text.len(),
            font: font.clone(),
            color: text_color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let runs = if self.content.is_empty() {
            vec![run]
        } else {
            let composing = self
                .marked_range
                .as_ref()
                .map(|marked| self.display_offset(marked.start)..self.display_offset(marked.end));
            let runs = marked_spans(text.len(), composing, &misspelled)
                .into_iter()
                .map(|(len, mark)| TextRun {
                    len,
                    underline: match mark {
                        Mark::Plain => None,
                        Mark::Composing => Some(UnderlineStyle {
                            color: Some(text_color),
                            thickness: px(1.),
                            wavy: false,
                        }),
                        Mark::Misspelled => Some(UnderlineStyle {
                            color: Some(danger_color),
                            thickness: px(1.),
                            wavy: true,
                        }),
                    },
                    ..run.clone()
                })
                .collect::<Vec<_>>();
            if self.pills.is_empty() || self.masked {
                runs
            } else {
                with_pills(runs, &pills::segments(text.len(), &self.pills))
            }
        };
        let runs = Rc::new(runs);
        *self.runs_cache.borrow_mut() = Some(RunsCache {
            content_version: self.content_version,
            masked: self.masked,
            placeholder: self.placeholder.clone(),
            marked_range: self.marked_range.clone(),
            pills: self.pills.clone(),
            misspelled,
            font,
            color,
            placeholder_color,
            danger_color,
            text: text.clone(),
            runs: runs.clone(),
        });
        (text, runs, pending)
    }

    fn apply_spell_results(&mut self, generation: u64, results: Vec<(String, bool)>) {
        let mut slot = self.spelling_cache.borrow_mut();
        let Some(cache) = slot.as_mut().filter(|cache| cache.generation == generation) else {
            return;
        };
        for (word, correct) in results {
            cache.memo.insert(&word, correct);
        }
        cache.content_version = None;
        drop(slot);
        *self.runs_cache.borrow_mut() = None;
    }

    /// Byte ranges of the misspelled words, empty while spell checking is off,
    /// the dictionaries are still loading or the field is masked.
    ///
    /// Caches all misspelled ranges independently of cursor position so moving
    /// the cursor never re-tokenizes or re-queries the dictionaries, and
    /// offloads large uncached pastes onto a background thread.
    fn misspelled(&self, cx: &App) -> (Rc<Vec<Range<usize>>>, Option<PendingSpellCheck>) {
        // The keyboard of a phone corrects and proposes itself.
        if native::native(cx).is_some() {
            return (Rc::default(), None);
        }
        if !checks_spelling(self.spell_check, self.masked, &self.content) {
            if self.content.is_empty() {
                // Drop cached word results once a draft is cleared/sent.
                self.spelling_cache.borrow_mut().take();
            }
            return (Rc::default(), None);
        }
        let cursor = self.selected_range.is_empty().then(|| self.cursor_offset());
        let mut slot = self.spelling_cache.borrow_mut();
        // Serve unchanged drafts from cache without bumping `spelling::used`,
        // so cursor blinks and unrelated redraws do not prevent idle
        // dictionaries from unloading after 5 minutes.
        if let Some(cache) = slot.as_ref()
            && cache.content_version == Some(self.content_version)
            && still_skipped(cache.skipped_cursor_word.as_ref(), cursor)
            && (spelling::current_generation(cx) == Some(cache.generation)
                || spelling::reloading(cx) == Some(cache.generation))
        {
            return (filter_cursor_word(&cache.all_misspelled, cursor), None);
        }
        let Some(checker) = spelling::checker(cx) else {
            return (Rc::default(), None);
        };
        // The answers carry over unless the dictionaries or the user's own
        // words changed since.
        let mut memo = slot
            .take()
            .filter(|cache| cache.generation == checker.generation)
            .map(|cache| cache.memo)
            .unwrap_or_default();
        let checkable = diddy_spell::words::checkable(&self.content);
        let mut uncached: Vec<String> = Vec::new();
        let mut seen_uncached: HashSet<&str> = HashSet::new();
        let mut skipped_cursor_word = None;
        for range in &checkable {
            // Do not spell-check the half-typed word touching the caret; it is
            // hidden by `filter_cursor_word` anyway and would otherwise query
            // the dictionary on every single keystroke.
            if Some(range.end) == cursor {
                skipped_cursor_word = Some(range.clone());
                continue;
            }
            let word = &self.content[range.clone()];
            if !memo.contains(word) && seen_uncached.insert(word) {
                uncached.push(word.to_owned());
            }
        }
        let pending = if uncached.len() <= SYNC_SPELL_WORD_LIMIT {
            for word in &uncached {
                memo.check(word, |w| checker.speller.is_correct(w, &checker.own));
            }
            None
        } else {
            // Paint known results now and check the rest off the UI thread.
            Some(PendingSpellCheck {
                checker: checker.clone(),
                words: uncached,
            })
        };
        let all_misspelled = Rc::new(
            checkable
                .iter()
                .filter(|range| memo.get(&self.content[(*range).clone()]) == Some(false))
                .cloned()
                .collect::<Vec<_>>(),
        );
        memo.trim(&self.content, &checkable);
        let filtered = filter_cursor_word(&all_misspelled, cursor);
        *slot = Some(SpellingCache {
            content_version: Some(self.content_version),
            generation: checker.generation,
            skipped_cursor_word,
            all_misspelled,
            memo,
        });
        (filtered, pending)
    }
}

/// Whether the word that was not checked, because the caret was at its end, is still being typed.
/// Once the caret is elsewhere it has to be checked.
fn still_skipped(skipped: Option<&Range<usize>>, cursor: Option<usize>) -> bool {
    skipped.is_none_or(|word| Some(word.end) == cursor)
}

/// Drops the misspelled word the caret is currently at the end of without
/// allocating when no misspelled word touches the caret.
fn filter_cursor_word(all: &Rc<Vec<Range<usize>>>, cursor: Option<usize>) -> Rc<Vec<Range<usize>>> {
    let Some(cursor) = cursor else {
        return all.clone();
    };
    if !all.iter().any(|range| range.end == cursor) {
        return all.clone();
    }
    Rc::new(
        all.iter()
            .filter(|range| range.end != cursor)
            .cloned()
            .collect(),
    )
}

fn spawn_spell_check(entity: &Entity<TextInput>, pending: PendingSpellCheck, cx: &mut App) {
    let speller = pending.checker.speller;
    let own = pending.checker.own;
    let generation = pending.checker.generation;
    let words = pending.words;
    let task = cx.background_spawn(async move {
        words
            .into_iter()
            .map(|word| {
                let ok = speller.is_correct(&word, &own);
                (word, ok)
            })
            .collect::<Vec<_>>()
    });
    let weak = entity.downgrade();
    cx.spawn(async move |cx| {
        let results = task.await;
        let _ = weak.update(cx, |this, cx| {
            this.apply_spell_results(generation, results);
            cx.notify();
        });
    })
    .detach();
}

/// How a stretch of the text is underlined.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mark {
    Plain,
    /// IME composition.
    Composing,
    Misspelled,
}

/// `0..len` cut into consecutive stretches (lengths and marks). The
/// composition wins over a misspelled word it overlaps.
/// Splits `runs` where the pills start and end and sets the pills in medium
/// weight. `segments` covers the text in order, as `pills::segments` gives it.
fn with_pills(runs: Vec<TextRun>, segments: &[(Range<usize>, bool)]) -> Vec<TextRun> {
    let mut out = Vec::with_capacity(runs.len() + segments.len());
    let mut at = 0;
    for run in runs {
        let range = at..at + run.len;
        at = range.end;
        for (segment, pill) in segments {
            let start = segment.start.max(range.start);
            let end = segment.end.min(range.end);
            if start >= end {
                continue;
            }
            let mut piece = TextRun {
                len: end - start,
                ..run.clone()
            };
            if *pill {
                piece.font.weight = gpui::FontWeight::MEDIUM;
            }
            out.push(piece);
        }
    }
    out
}

fn marked_spans(
    len: usize,
    composing: Option<Range<usize>>,
    misspelled: &[Range<usize>],
) -> Vec<(usize, Mark)> {
    let mut marks = misspelled
        .iter()
        .filter(|word| {
            composing
                .as_ref()
                .is_none_or(|c| word.end <= c.start || word.start >= c.end)
        })
        .map(|word| (word.clone(), Mark::Misspelled))
        .collect::<Vec<_>>();
    marks.extend(composing.map(|c| (c, Mark::Composing)));
    marks.sort_by_key(|(range, _)| range.start);
    let mut spans = Vec::new();
    let mut at = 0;
    for (range, mark) in marks {
        let start = range.start.clamp(at, len);
        let end = range.end.clamp(start, len);
        if start > at {
            spans.push((start - at, Mark::Plain));
        }
        if end > start {
            spans.push((end - start, mark));
        }
        at = end;
    }
    if len > at {
        spans.push((len - at, Mark::Plain));
    }
    spans
}

impl Element for TextElement {
    type RequestLayoutState = ();
    type PrepaintState = PrepaintState;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        let input = self.input.read(cx);
        if !input.is_multiline() {
            style.size.height = window.line_height().into();
            return (window.request_layout(style, [], cx), ());
        }
        let max_height = (window.viewport_size().height * 0.5).max(window.line_height() * 2.);
        // Height follows the wrapped text, up to the maximum.
        let text_style = window.text_style();
        let line_height = window.line_height();
        let font_size = text_style.font_size.to_pixels(window.rem_size());
        let entity = self.input.clone();
        let layout_id =
            window.request_measured_layout(style, move |known, available, window, cx| {
                let width = known.width.unwrap_or(match available.width {
                    gpui::AvailableSpace::Definite(width) => width,
                    _ => px(400.),
                });
                let (layout, pending) = {
                    let input = entity.read(cx);
                    let placeholder = cx.theme().placeholder();
                    let (text, runs, pending) = input.text_runs(&text_style, placeholder, cx);
                    let layout =
                        input.shaped_multiline(text, font_size, &runs, width, line_height, window);
                    (layout, pending)
                };
                if let Some(pending) = pending {
                    spawn_spell_check(&entity, pending, cx);
                }
                size(width, layout.height().min(max_height).max(line_height))
            });
        (layout_id, ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let theme = cx.theme().clone();
        let style = window.text_style();
        let (text, runs, pending) = self
            .input
            .read(cx)
            .text_runs(&style, theme.placeholder(), cx);
        if let Some(pending) = pending {
            spawn_spell_check(&self.input, pending, cx);
        }
        let input = self.input.read(cx);
        let font_size = style.font_size.to_pixels(window.rem_size());
        let content_version = input.content_version;
        let cursor_width = px(2.);

        if input.is_multiline() {
            let line_height = window.line_height();
            let layout = input.shaped_multiline(
                text,
                font_size,
                &runs,
                bounds.size.width,
                line_height,
                window,
            );
            let empty = input.content.is_empty();
            let cursor_at = if empty { 0 } else { input.cursor_offset() };
            let cursor_point = layout.point_for_offset(cursor_at);
            // Keep the cursor in view, unless the user scrolled with the wheel.
            let max_scroll = (layout.height() - bounds.size.height).max(px(0.));
            let mut scroll_y = input.scroll_y;
            if input.follow_cursor {
                if cursor_point.y < scroll_y {
                    scroll_y = cursor_point.y;
                }
                if cursor_point.y + line_height > scroll_y + bounds.size.height {
                    scroll_y = cursor_point.y + line_height - bounds.size.height;
                }
            }
            scroll_y = scroll_y.clamp(px(0.), max_scroll);
            let selection = input.selected_range.clone();
            let text_len = input.content.len();
            let origin = layout::text_origin(bounds.origin, scroll_y);
            let selections: Vec<PaintQuad> = if empty || selection.is_empty() {
                Vec::new()
            } else {
                layout
                    .selection_rects(selection.clone(), text_len, origin)
                    .map(|rect| fill(rect, theme.selection))
                    .collect()
            };
            let pill_quads: Vec<PaintQuad> = input
                .pills
                .iter()
                .filter(|pill| pill.end <= text_len && !empty)
                .flat_map(|pill| layout.selection_rects(pill.clone(), text_len, origin))
                .map(|rect| {
                    // A little wider than the text and a little lower than the line.
                    let bounds = Bounds::new(
                        rect.origin + point(-px(2.), px(2.)),
                        size(rect.size.width + px(4.), rect.size.height - px(4.)),
                    );
                    gpui::quad(
                        bounds,
                        px(6.),
                        theme.surface_variant,
                        px(1.),
                        theme.surface_variant_line,
                        gpui::BorderStyle::default(),
                    )
                })
                .collect();
            let cursor = (selections.is_empty()).then(|| {
                fill(
                    Bounds::new(origin + cursor_point, size(cursor_width, line_height)),
                    theme.ring,
                )
            });
            self.input.update(cx, |input, _| {
                input.scroll_y = scroll_y;
                input.follow_cursor = false;
            });
            return PrepaintState {
                content_version,
                single: None,
                multi: Some(layout),
                origin,
                cursor,
                selections,
                pills: pill_quads,
            };
        }

        let (text, runs) = input.fitted(text, &runs, font_size, bounds.size.width, window);
        let line = input.shaped_single_line(text, font_size, &runs, window);
        let (cursor_x, selection_x) = if input.content.is_empty() {
            (px(0.), None)
        } else {
            let x = |offset| line.x_for_index(input.display_offset(offset));
            let selection = (!input.selected_range.is_empty())
                .then(|| x(input.selected_range.start)..x(input.selected_range.end));
            (x(input.cursor_offset()), selection)
        };

        // Keep the cursor in view, and don't leave empty space on the right
        // after deleting from a scrolled line.
        let width = bounds.size.width;
        let mut scroll_x = input.scroll_x;
        if cursor_x - scroll_x + cursor_width > width {
            scroll_x = cursor_x + cursor_width - width;
        }
        if cursor_x < scroll_x {
            scroll_x = cursor_x;
        }
        scroll_x = scroll_x
            .min((line.width + cursor_width - width).max(px(0.)))
            .max(px(0.));
        self.input.update(cx, |input, _| input.scroll_x = scroll_x);

        let origin = point(bounds.left() - scroll_x, bounds.top());
        let height = bounds.size.height;
        let cursor = Some(fill(
            Bounds::new(
                point(origin.x + cursor_x, origin.y),
                size(cursor_width, height),
            ),
            theme.ring,
        ));
        let selection = selection_x.map(|range| {
            fill(
                Bounds::from_corners(
                    point(origin.x + range.start, origin.y),
                    point(origin.x + range.end, origin.y + height),
                ),
                theme.selection,
            )
        });
        let cursor = if selection.is_some() { None } else { cursor };

        PrepaintState {
            content_version,
            single: Some(line),
            multi: None,
            origin,
            cursor,
            selections: selection.into_iter().collect(),
            pills: Vec::new(),
        }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus_handle = self.input.read(cx).focus_handle.clone();
        window.handle_input(
            &focus_handle,
            ElementInputHandler::new(bounds, self.input.clone()),
            cx,
        );

        let input = self.input.read(cx);
        if let Some(native) = native::native(cx)
            && focus_handle.is_focused(window)
        {
            (native.field)(input.kind, input.masked);
        }
        if !input.read_only {
            let (kind, focused) = (input.kind, focus_handle.is_focused(window));
            let field = |cx: &App| {
                let input = self.input.read(cx);
                native::FormField {
                    id: self.input.entity_id().as_u64(),
                    kind,
                    secret: input.masked,
                    label: input.placeholder.clone(),
                    text: input.content.clone(),
                    selection: input.range_to_utf16(&input.selected_range),
                    focused,
                    bounds,
                    action: keyboard(kind, false, input.masked).input_action,
                }
            };
            let handle = window.window_handle();
            native::drawing_field(self.input.downgrade(), handle, cx, field, kind);
        }
        self.hear_long_presses(bounds, window);
        // A drag goes on wherever the pointer is: the field is often only one
        // row high.
        if self.input.read(cx).drag.is_some() {
            let input = self.input.clone();
            window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                if phase == DispatchPhase::Bubble {
                    input.update(cx, |input, cx| input.on_drag(event, window, cx));
                }
            });
        }

        let line_height = window.line_height();
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            for pill in prepaint.pills.drain(..) {
                window.paint_quad(pill);
            }
            for selection in prepaint.selections.drain(..) {
                window.paint_quad(selection);
            }
            if let Some(multi) = &prepaint.multi {
                multi.paint(prepaint.origin, window, cx);
            } else if let Some(line) = &prepaint.single
                && let Err(err) = line.paint(
                    prepaint.origin,
                    line_height,
                    gpui::TextAlign::Left,
                    None,
                    window,
                    cx,
                )
            {
                tracing::warn!("painting text input failed: {err:#}");
            }
            let input = self.input.read(cx);
            if caret_shown(
                focus_handle.is_focused(window),
                window.is_window_active(),
                input.read_only,
                input.blink.read(cx).hidden(),
            ) && let Some(cursor) = prepaint.cursor.take()
            {
                window.paint_quad(cursor);
            }
        });

        let content_version = prepaint.content_version;
        self.input.update(cx, |input, _| {
            input.last_layout = prepaint.single.take().map(|layout| Painted {
                content_version,
                layout,
            });
            input.last_multi = prepaint.multi.take().map(|layout| Painted {
                content_version,
                layout,
            });
            input.last_bounds = Some(bounds);
        });
    }
}

impl TextElement {
    fn hear_long_presses(&self, bounds: Bounds<Pixels>, window: &mut Window) {
        // A finger seldom hits a single line exactly.
        let reach = bounds.dilate(px(8.));
        let reach = reach.intersect(&window.content_mask().bounds.dilate(px(8.)));
        let input = self.input.clone();
        // Before the menus and tooltips of what the field lies on.
        window.on_mouse_event(move |event: &LongPressEvent, phase, window, cx| {
            if phase != gpui::DispatchPhase::Capture {
                return;
            }
            let mine = match event.phase {
                TouchPhase::Started => reach.contains(&event.start_position),
                _ => input.read(cx).pressed,
            };
            if mine {
                window.prevent_default();
                cx.stop_propagation();
                input.update(cx, |input, cx| input.on_long_press(event, window, cx));
            }
        });
    }
}

/// What the on-screen keyboard of a phone does for a field: only sentences are corrected, and
/// the return key says what it does.
fn keyboard(kind: FieldKind, multiline: bool, masked: bool) -> TextInputConfiguration {
    let corrects = kind.corrects() && !masked;
    TextInputConfiguration {
        autocorrect: corrects,
        suggestions: corrects,
        autocapitalize: if masked {
            gpui::Autocapitalize::None
        } else {
            kind.capitals()
        },
        input_action: match kind {
            _ if multiline => TextInputAction::Unspecified,
            FieldKind::Search => TextInputAction::Search,
            FieldKind::Username | FieldKind::NewPassword | FieldKind::Email => {
                TextInputAction::Next
            }
            FieldKind::Password | FieldKind::Address => TextInputAction::Go,
            _ => TextInputAction::Done,
        },
    }
}

/// The keys bound to `action` where `focus` is, as the platform writes them.
fn shortcut(
    action: &dyn Action,
    focus: &FocusHandle,
    window: &Window,
    cx: &App,
) -> Option<SharedString> {
    let binding = window.highest_precedence_binding_for_action_in(action, focus)?;
    let os = cx.platform_info().os;
    let keys: Vec<String> = binding
        .keystrokes()
        .iter()
        .map(|keystroke| {
            if cfg!(target_os = "macos") {
                // GPUI already writes these the macOS way, e.g. ⌘⇧Z.
                keystroke.display(os).to_string()
            } else {
                keys_label(keystroke.modifiers(), keystroke.key(), false)
            }
        })
        .collect();
    Some(keys.join(" ").into())
}

/// Newlines would break a single-line layout.
fn single_line(text: &str) -> String {
    text.replace("\r\n", " ").replace(['\n', '\r'], " ")
}

/// Measure the translated label, including its ellipsis, in the field's font.
/// None keeps the original text and runs. Only cut between grapheme clusters.
fn fit_placeholder(text: &str, mut fits: impl FnMut(&str) -> bool) -> Option<String> {
    if fits(text) {
        return None;
    }
    let boundaries: Vec<_> = text.grapheme_indices(true).map(|(i, _)| i).collect();
    let candidate = |end: usize| format!("{}…", text[..end].trim_end());
    let count = boundaries.partition_point(|&end| fits(&candidate(end)));
    Some(if count == 0 {
        String::new()
    } else {
        candidate(boundaries[count - 1])
    })
}

fn grapheme_before(text: &str, offset: usize) -> usize {
    text.grapheme_indices(true)
        .rev()
        .find_map(|(i, _)| (i < offset).then_some(i))
        .unwrap_or(0)
}

fn grapheme_after(text: &str, offset: usize) -> usize {
    text.grapheme_indices(true)
        .find_map(|(i, _)| (i > offset).then_some(i))
        .unwrap_or(text.len())
}

/// Start of the word the cursor is in, or of the previous one.
fn word_start_before(text: &str, offset: usize) -> usize {
    text[..offset]
        .unicode_word_indices()
        .next_back()
        .map_or(0, |(i, _)| i)
}

/// End of the word the cursor is in, or of the next one.
fn word_end_after(text: &str, offset: usize) -> usize {
    text[offset..]
        .unicode_word_indices()
        .next()
        .map_or(text.len(), |(i, word)| offset + i + word.len())
}

fn utf16_to_utf8(text: &str, offset: usize) -> usize {
    let mut utf16 = 0;
    for (i, ch) in text.char_indices() {
        if utf16 >= offset {
            return i;
        }
        utf16 += ch.len_utf16();
    }
    text.len()
}

fn utf8_to_utf16(text: &str, offset: usize) -> usize {
    text[..offset.min(text.len())].encode_utf16().count()
}

/// Whether a field's `text` gets its spelling checked, which is also when
/// it asks for the dictionaries to load (#594): only fields that check
/// spelling, never a masked one (a password), and only once there is text,
/// typed or restored as a draft. The "Spell Checking" setting is asked
/// separately, by [`spelling`].
fn checks_spelling(spell_check: bool, masked: bool, text: &str) -> bool {
    spell_check && !masked && !text.is_empty()
}

/// Offset in the masked text for a byte offset in `text`.
fn masked_offset(text: &str, offset: usize) -> usize {
    text[..offset].chars().count() * MASK.len_utf8()
}

/// Byte offset in `text` for an offset in its masked text.
fn unmasked_offset(text: &str, masked: usize) -> usize {
    text.char_indices()
        .nth(masked / MASK.len_utf8())
        .map_or(text.len(), |(i, _)| i)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_word_is_checked_once_the_caret_left_its_end() {
        assert!(still_skipped(None, Some(3)));
        assert!(still_skipped(Some(&(0..4)), Some(4)));
        assert!(!still_skipped(Some(&(0..4)), Some(2)));
        // Something is selected.
        assert!(!still_skipped(Some(&(0..4)), None));
    }

    #[test]
    fn navigation_before_repaint_rejects_a_row_start_inside_an_emoji() {
        let old = "a\nbc";
        let painted = Painted {
            content_version: 7,
            layout: old.find('b').unwrap(),
        };
        let down = |version| painted.current(version).copied();
        assert_eq!(down(7), Some(2));

        let replacement = "😀";
        assert_eq!(old.len(), replacement.len());
        assert!(!replacement.is_char_boundary(painted.layout));
        assert_eq!(down(8), None);
    }

    #[test]
    fn a_click_takes_more_with_every_repeat() {
        assert_eq!(unit_of_click(1, false, true), Unit::Char);
        assert_eq!(unit_of_click(2, false, true), Unit::Word);
        assert_eq!(unit_of_click(3, false, true), Unit::Line);
        assert_eq!(unit_of_click(3, false, false), Unit::All);
        // A password says nothing about its words.
        assert_eq!(unit_of_click(2, true, false), Unit::All);
    }

    #[test]
    fn a_drag_by_words_keeps_the_word_it_began_in() {
        let text = "gr\u{fc}n und \u{1f600} rot";
        let und = 6..9;
        assert_eq!(unit_at(text, Unit::Word, 7), und);
        let to = |offset| dragged(text, Unit::Word, &und, offset);
        // Within it, forward past the emoji and back before it.
        assert_eq!(to(8), (und.clone(), false));
        assert_eq!(to(11), (6..14, false));
        assert_eq!(to(text.len()), (6..text.len(), false));
        assert_eq!(to(2), (0..9, true));
        assert_eq!(to(0), (0..9, true));
    }

    #[test]
    fn a_drag_by_lines_takes_whole_lines() {
        let text = "one\ntwo\n\nfour";
        assert_eq!(unit_at(text, Unit::Line, 3), 0..3);
        assert_eq!(unit_at(text, Unit::Line, 4), 4..7);
        assert_eq!(unit_at(text, Unit::Line, 8), 8..8);
        assert_eq!(unit_at(text, Unit::Line, text.len()), 9..13);
        let two = 4..7;
        assert_eq!(dragged(text, Unit::Line, &two, 11), (4..13, false));
        assert_eq!(dragged(text, Unit::Line, &two, 1), (0..7, true));
        assert_eq!(dragged(text, Unit::Line, &two, 8), (4..8, false));
        assert_eq!(dragged(text, Unit::All, &(0..13), 5), (0..13, false));
    }

    #[test]
    fn a_drag_by_letters_goes_either_way() {
        let anchor = 3..3;
        assert_eq!(dragged("abcdef", Unit::Char, &anchor, 5), (3..5, false));
        assert_eq!(dragged("abcdef", Unit::Char, &anchor, 1), (1..3, true));
        assert_eq!(dragged("abcdef", Unit::Char, &anchor, 3), (3..3, false));
    }

    #[test]
    fn up_goes_to_the_start_before_it_is_the_owners() {
        assert!(up_goes_to_start(true, 4));
        assert!(!up_goes_to_start(true, 0));
        assert!(!up_goes_to_start(false, 4));
    }

    #[test]
    fn selection_before_repaint_rejects_a_hit_past_shorter_text() {
        let old = "first\nsecond";
        let painted = Painted {
            content_version: 3,
            layout: old.find("second").unwrap(),
        };
        let hit = |version| painted.current(version).copied();
        assert_eq!(hit(3), Some(6));

        let replacement = "a\nb";
        assert!(painted.layout > replacement.len());
        assert_eq!(hit(4), None);
        assert_eq!(&replacement[..hit(4).unwrap_or(0)], "");
    }

    #[test]
    fn composition_rejects_a_name_correction_and_undoes_a_crossing_edit_once() {
        let before = Snapshot {
            content: "hi Alice!".into(),
            selected_range: 8..8,
            selection_reversed: false,
        };
        let pill = 3..8;
        let pills = std::slice::from_ref(&pill);
        let mut marked = None;
        let mut undo = UndoStack::new(UNDO_STEPS);
        assert_eq!(
            prepare_mark(
                before.clone(),
                pills,
                Some(4..7),
                "x",
                &mut marked,
                &mut undo
            ),
            None
        );
        assert!(marked.is_none());
        assert!(!undo.can_undo());

        assert_eq!(
            prepare_mark(
                before.clone(),
                pills,
                Some(6..9),
                "ab",
                &mut marked,
                &mut undo
            ),
            Some(3..9)
        );
        assert_eq!(marked, Some(3..5));
        let mut current = before.clone();
        current.content = "hi ab".into();
        assert_eq!(
            prepare_mark(
                current.clone(),
                pills,
                Some(4..5),
                "字",
                &mut marked,
                &mut undo
            ),
            Some(4..5)
        );
        assert_eq!(marked, Some(4..7));
        current.content = "hi a字".into();
        assert_eq!(undo.undo(current).unwrap().content, before.content);
        assert!(!undo.can_undo());
    }

    #[test]
    fn cancelling_composition_beside_a_mention_removes_only_the_mark() {
        let mut current = Snapshot {
            content: "hi Alice".into(),
            selected_range: 8..8,
            selection_reversed: false,
        };
        let pill = 3..8;
        let pills = std::slice::from_ref(&pill);
        let mut marked = None;
        let mut undo = UndoStack::new(UNDO_STEPS);
        assert_eq!(
            prepare_mark(
                current.clone(),
                pills,
                Some(8..8),
                "字",
                &mut marked,
                &mut undo
            ),
            Some(8..8)
        );
        current.content = "hi Alice字".into();
        assert_eq!(
            prepare_mark(current, pills, None, "", &mut marked, &mut undo),
            Some(8..11)
        );
        assert!(marked.is_none());
    }

    #[test]
    fn spelling_is_checked_in_unmasked_fields_with_text_only() {
        // A restored draft is text like any typed one.
        assert!(checks_spelling(true, false, "a draft"));
        // An empty field does not load the dictionaries yet.
        assert!(!checks_spelling(true, false, ""));
        // Neither do passwords nor fields that never check spelling.
        assert!(!checks_spelling(true, true, "secret"));
        assert!(!checks_spelling(false, false, "a search"));
    }

    #[test]
    fn placeholder_measures_the_translation_and_keeps_whole_graphemes() {
        let fit = |text: &str, width| fit_placeholder(text, |s| s.graphemes(true).count() <= width);
        assert_eq!(fit("An 👩‍💻é!", 6), None);
        assert_eq!(fit("An 👩‍💻é!", 5).as_deref(), Some("An 👩‍💻…"));
        assert_eq!(fit("équipe", 2).as_deref(), Some("é…"));
        assert_eq!(fit("Nachricht an Mia", 1).as_deref(), Some("…"));
        assert_eq!(fit("Message", 0).as_deref(), Some(""));
    }

    #[test]
    fn graphemes_stay_whole() {
        let text = "ae\u{301}🙂b"; // a, e + combining accent, emoji, b
        assert_eq!(grapheme_after(text, 0), 1);
        assert_eq!(grapheme_after(text, 1), 4);
        assert_eq!(grapheme_after(text, 4), 8);
        assert_eq!(grapheme_before(text, 8), 4);
        assert_eq!(grapheme_before(text, 4), 1);
        assert_eq!(grapheme_before(text, 0), 0);
        assert_eq!(grapheme_after(text, text.len()), text.len());
    }

    #[test]
    fn word_motion() {
        let text = "hello, big world";
        assert_eq!(word_start_before(text, text.len()), 11);
        assert_eq!(word_start_before(text, 11), 7);
        assert_eq!(word_start_before(text, 9), 7);
        assert_eq!(word_start_before(text, 3), 0);
        assert_eq!(word_end_after(text, 0), 5);
        assert_eq!(word_end_after(text, 5), 10);
        assert_eq!(word_end_after(text, 12), 16);
        assert_eq!(word_end_after(text, 16), 16);
    }

    #[test]
    fn only_messages_are_corrected_and_passwords_never() {
        let message = keyboard(FieldKind::Prose, true, false);
        assert!(message.autocorrect && message.suggestions);
        assert_eq!(message.autocapitalize, gpui::Autocapitalize::Sentences);
        // Return makes a new line there, as in Messages.
        assert_eq!(message.input_action, TextInputAction::Unspecified);
        for kind in [
            FieldKind::Username,
            FieldKind::Password,
            FieldKind::Address,
            FieldKind::Exact,
            FieldKind::Search,
        ] {
            let field = keyboard(kind, false, kind == FieldKind::Password);
            assert!(!field.autocorrect && !field.suggestions, "{kind:?}");
            assert_eq!(field.autocapitalize, gpui::Autocapitalize::None);
        }
        assert!(!keyboard(FieldKind::Prose, false, true).autocorrect);
        assert_eq!(
            keyboard(FieldKind::Search, false, false).input_action,
            TextInputAction::Search
        );
    }

    #[test]
    fn umlauts_and_emoji_do_not_shift_ranges() {
        // What UIKit counts: "ü" is one, "👍🏽" four, a family eleven.
        let text = "für 👍🏽 und 👨‍👩‍👧‍👦 da";
        let word = |word: &str| {
            let start = text.find(word).unwrap();
            start..start + word.len()
        };
        for part in ["für", "👍🏽", "und", "👨‍👩‍👧‍👦", "da"] {
            let bytes = word(part);
            let units = utf8_to_utf16(text, bytes.start)..utf8_to_utf16(text, bytes.end);
            let expected: Vec<u16> = part.encode_utf16().collect();
            let all: Vec<u16> = text.encode_utf16().collect();
            assert_eq!(all[units.clone()], expected, "{part}");
            assert_eq!(utf16_to_utf8(text, units.start), bytes.start);
            assert_eq!(utf16_to_utf8(text, units.end), bytes.end);
        }
    }

    #[test]
    fn utf16_round_trip() {
        let text = "e🙂漢";
        assert_eq!(utf8_to_utf16(text, text.len()), 4);
        assert_eq!(utf16_to_utf8(text, 1), 1);
        assert_eq!(utf16_to_utf8(text, 3), 5);
        assert_eq!(utf16_to_utf8(text, 99), text.len());
        for (i, _) in text.char_indices() {
            assert_eq!(utf16_to_utf8(text, utf8_to_utf16(text, i)), i);
        }
    }

    #[test]
    fn masking_maps_offsets_per_char() {
        let text = "pä🙂";
        assert_eq!(masked_offset(text, 0), 0);
        assert_eq!(masked_offset(text, 1), 3);
        assert_eq!(masked_offset(text, 3), 6);
        assert_eq!(masked_offset(text, text.len()), 9);
        for (i, _) in text.char_indices() {
            assert_eq!(unmasked_offset(text, masked_offset(text, i)), i);
        }
        assert_eq!(unmasked_offset(text, 9), text.len());
    }

    #[test]
    fn spans_cover_the_text_with_words_and_composition() {
        use Mark::*;
        assert_eq!(marked_spans(10, None, &[]), [(10, Plain)]);
        assert_eq!(
            marked_spans(12, None, &[0..3, 6..9]),
            [(3, Misspelled), (3, Plain), (3, Misspelled), (3, Plain)]
        );
        // The composition hides a misspelled word it touches.
        assert_eq!(
            marked_spans(10, Some(5..8), &[0..2, 4..7]),
            [(2, Misspelled), (3, Plain), (3, Composing), (2, Plain)]
        );
        // Ranges past the end are clamped.
        assert_eq!(
            marked_spans(4, None, &[2..9, 9..12]),
            [(2, Plain), (2, Misspelled)]
        );
        assert!(marked_spans(0, None, &[]).is_empty());
    }

    #[test]
    fn pills_split_the_runs_and_are_medium() {
        let run = |len: usize, wavy: bool| TextRun {
            len,
            font: gpui::font("Test"),
            color: gpui::black(),
            background_color: None,
            underline: wavy.then(|| UnderlineStyle {
                color: None,
                thickness: px(1.),
                wavy: true,
            }),
            strikethrough: None,
        };
        // A misspelled word (0..4) and a pill (2..6) overlap.
        let runs = with_pills(
            vec![run(4, true), run(6, false)],
            &[(0..2, false), (2..6, true), (6..10, false)],
        );
        let shape: Vec<_> = runs
            .iter()
            .map(|run| {
                (
                    run.len,
                    run.underline.is_some(),
                    run.font.weight == gpui::FontWeight::MEDIUM,
                )
            })
            .collect();
        assert_eq!(
            shape,
            [
                (2, true, false),
                (2, true, true),
                (2, false, true),
                (4, false, false)
            ]
        );
    }

    #[test]
    fn pasted_newlines_become_spaces() {
        assert_eq!(single_line("a\r\nb\nc\rd"), "a b c d");
    }
}
