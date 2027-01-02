//! The field in which a message is changed where it stands, with the menu for
//! people, rooms and emoji the composer has.

use std::cell::Cell;
use std::rc::Rc;

use diddy_core::{CoreEvent, Mention};
use gpui::prelude::*;
use gpui::{
    Anchor, AnyElement, App, Bounds, Context, Entity, EventEmitter, FocusHandle, Focusable, Pixels,
    Window, anchored, canvas, deferred, div, px,
};

use crate::components::{InputEvent, TextInput};
use crate::emoji::PickedEmoji;
use crate::message_model::named_first;
use crate::native::FieldKind;
use crate::state::AppState;
use crate::theme::fs;
use crate::views::workspace::autocomplete::{Completes, Completion};

/// What the menu needs above the field; with less it opens below.
const MENU_HEIGHT: f32 = 330.;
/// How wide the menu is at most.
const MENU_WIDTH: f32 = 440.;

pub enum EditFieldEvent {
    /// Enter, in the way the settings have it send.
    Save,
    Cancel,
    Changed,
}

pub struct EditField {
    room_id: String,
    input: Entity<TextInput>,
    /// The message's mentions and those picked since.
    mentions: Vec<Mention>,
    completion: Completion,
    /// The text and the cursor the menu and the pills are for.
    seen: (u64, usize),
    /// Where the field was drawn last.
    bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
}

impl EventEmitter<EditFieldEvent> for EditField {}

impl Focusable for EditField {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.input.focus_handle(cx)
    }
}

impl Completes for EditField {
    fn completion(&self) -> &Completion {
        &self.completion
    }

    fn completion_mut(&mut self) -> &mut Completion {
        &mut self.completion
    }

    fn composer(&self) -> &Entity<TextInput> {
        &self.input
    }

    fn room(&self, _: &App) -> Option<String> {
        Some(self.room_id.clone())
    }

    fn mentions(&self) -> &[Mention] {
        &self.mentions
    }

    fn mentions_mut(&mut self) -> &mut Vec<Mention> {
        &mut self.mentions
    }

    fn edits(&self) -> bool {
        true
    }

    // An edit does not change what kind of message it is.
    fn runs_command(&self, _: &str) -> bool {
        false
    }
}

impl EditField {
    pub fn new(
        room_id: String,
        text: &str,
        mentions: Vec<Mention>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| {
            TextInput::new(window, cx)
                .kind(FieldKind::Prose)
                .multiline(true)
                .placeholder(diddy_i18n::t!("Edit Message"))
        });
        input.update(cx, |input, cx| input.set_value(text, window, cx));
        cx.subscribe_in(&input, window, Self::on_input).detach();
        cx.observe_in(&input, window, |this, input, window, cx| {
            let input = input.read(cx);
            let seen = (input.content_version(), input.cursor());
            // A blinking cursor also notifies.
            let before = std::mem::replace(&mut this.seen, seen);
            if before == seen {
                return;
            }
            this.follow_cursor(window, cx);
            if before.0 != seen.0 {
                this.sync_pills(cx);
            }
        })
        .detach();
        // The server's answer about packs comes after the `:` menu has those
        // that were known.
        cx.subscribe_in(
            &AppState::global(cx),
            window,
            |this, _, event: &CoreEvent, window, cx| {
                if let CoreEvent::MentionDataChanged(rooms) = event {
                    this.invalidate_mentions(rooms.as_deref(), window, cx);
                }
                if matches!(event, CoreEvent::StickerPacksChanged) {
                    this.reload_custom_emoji(window, cx);
                }
            },
        )
        .detach();
        let mut this = Self {
            room_id,
            input,
            mentions,
            completion: Completion::default(),
            seen: Default::default(),
            bounds: Rc::default(),
        };
        this.sync_pills(cx);
        this
    }

    fn on_input(
        &mut self,
        _: &Entity<TextInput>,
        event: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let open = self.completion.menu.is_some();
        match event {
            InputEvent::PressEnter {
                shift: false,
                secondary,
            } => {
                if self.accept_autocomplete(window, cx) {
                } else if crate::settings::get(cx).enter_sends(*secondary) {
                    cx.emit(EditFieldEvent::Save);
                } else {
                    self.input
                        .update(cx, |input, cx| input.insert("\n", window, cx));
                }
            }
            // With nothing to complete, Tab goes on to the buttons.
            InputEvent::PressTab => {
                if !self.accept_autocomplete(window, cx) {
                    window.focus_next(cx);
                }
            }
            InputEvent::PressDown => self.move_autocomplete(1, cx),
            InputEvent::PressUp if open => self.move_autocomplete(-1, cx),
            InputEvent::PressEscape if open => self.close_autocomplete(cx),
            InputEvent::PressEscape => cx.emit(EditFieldEvent::Cancel),
            InputEvent::Change => {
                self.update_autocomplete(window, cx);
                cx.emit(EditFieldEvent::Changed);
            }
            _ => {}
        }
    }

    pub fn revision(&self, cx: &App) -> u64 {
        self.input.read(cx).content_version()
    }

    /// The text as it stands there, and its mentions.
    pub fn written(&self, cx: &App) -> (String, Vec<Mention>) {
        let text = self.input.read(cx).value().to_owned();
        (text, self.mentions.clone())
    }

    /// Goes on writing.
    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        self.input.focus_handle(cx).focus(window, cx);
    }

    /// Writes `text`, which names `mentions`, in the place of what is there. Undo brings that back.
    pub fn replace(
        &mut self,
        text: &str,
        mentions: &[Mention],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.mentions = named_first(mentions, &self.mentions);
        self.input.update(cx, |input, cx| {
            input.replace_range(0..input.value().len(), text, window, cx);
        });
        self.focus(window, cx);
    }

    /// Puts `emoji` where the cursor is.
    pub fn insert_emoji(
        &mut self,
        emoji: &PickedEmoji,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = emoji.write(&mut self.mentions);
        self.input
            .update(cx, |input, cx| input.insert(&text, window, cx));
    }

    /// The menu over the messages around, which would cut it off.
    fn menu(&self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let menu = self.autocomplete_menu(cx)?;
        let field = self.bounds.get()?;
        let below = field.top() < fs(MENU_HEIGHT).to_pixels(window.rem_size());
        let width = field.size.width.min(px(MENU_WIDTH));
        let gap = px(8.);
        Some(
            deferred(
                anchored()
                    .anchor(if below {
                        Anchor::TopLeft
                    } else {
                        Anchor::BottomLeft
                    })
                    .position(if below {
                        field.bottom_left() + gpui::point(px(0.), gap)
                    } else {
                        field.origin - gpui::point(px(0.), gap)
                    })
                    .snap_to_window_with_margin(gap)
                    .child(div().w(width).child(menu)),
            )
            .with_priority(1)
            .into_any_element(),
        )
    }
}

impl Render for EditField {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let bounds = self.bounds.clone();
        div()
            .relative()
            .child(
                canvas(move |area, _, _| bounds.set(Some(area)), |_, _, _, _| {})
                    .absolute()
                    .size_full(),
            )
            .child(self.input.clone())
            .children(self.menu(window, cx))
    }
}
