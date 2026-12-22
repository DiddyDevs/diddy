//! The text of a message in the timeline and the thread panel: parsed once,
//! emotes with the sender's name, the "(edited)" note, emoji-only messages,
//! and mentions labelled with names and opening a profile or room on click.

use std::collections::HashMap;
use std::rc::Rc;

use diddy_core::{EventContent, EventItem, MessageStyle, TimelineItem, UserRef};
use gpui::prelude::*;
use gpui::{AnyElement, Context, EventEmitter, div, px};

use super::message_actions::MessageIntent;
use crate::message_model::{BodySource, sender_name_in};
use crate::rich_text::{
    ClearSelection, CopySelection, EDITED_NOTE, Mention, MentionContext, RichText,
    SELECTION_CONTEXT, clear_active, copy_active, rich_text_element_in,
};
use crate::state::AppState;
use crate::theme::Theme;

pub const JUMBO_EMOJI_SIZE: f32 = 22.5;
const JUMBO_LINE_HEIGHT: f32 = 30.;

/// Parsed message texts by timeline item id. Keeps revealed spoilers and the
/// state of code blocks across frames; a changed text is parsed again.
#[derive(Default)]
pub struct Bodies(HashMap<String, (BodySource, Rc<RichText>)>);

impl Bodies {
    pub fn clear(&mut self) {
        self.0.clear();
    }

    /// Whether one of the texts mentions `user_id`.
    pub fn mention(&self, user_id: &str) -> bool {
        self.0.values().any(|(_, rich)| {
            rich.mentions()
                .iter()
                .any(|mention| matches!(mention, Mention::User(id) if id.as_str() == user_id))
        })
    }

    /// The parsed text of `event`, or `None` if it is no text message.
    pub fn get(&mut self, id: &str, event: &EventItem) -> Option<Rc<RichText>> {
        let note = diddy_i18n::text(EDITED_NOTE);
        if let Some((source, rich)) = self.0.get(id)
            && source.is_of(event, note)
        {
            return Some(rich.clone());
        }
        let EventContent::Message {
            style,
            body,
            formatted_html,
            edited,
        } = &event.content
        else {
            return None;
        };
        let mut rich = match formatted_html {
            Some(html) => RichText::from_html(html),
            None => RichText::from_plain(body),
        };
        if *style == MessageStyle::Emote {
            rich = rich.emote(&event.sender.name);
        }
        if *edited {
            rich = rich.with_note(note);
        }
        let rich = Rc::new(rich);
        if let Some(source) = BodySource::of(event, note) {
            self.0.insert(id.to_owned(), (source, rich.clone()));
        }
        Some(rich)
    }
}

/// Who reads the message and the names of what it mentions: members by the name
/// of their newest message in `items` or their profile, rooms by their name.
pub fn mention_context<V>(
    rich: &RichText,
    items: &[TimelineItem],
    room_id: Option<&str>,
    cx: &mut Context<V>,
) -> MentionContext {
    let state = AppState::global(cx);
    let mut labels: HashMap<String, String> = HashMap::new();
    for mention in rich.mentions() {
        match mention {
            Mention::User(id) => {
                let name = match sender_name_in(items, id) {
                    Some(name) => Some(name.to_owned()),
                    None => {
                        state.update(cx, |state, cx| state.ensure_profile(id, cx));
                        state
                            .read(cx)
                            .profile(id)
                            .and_then(|profile| profile.display_name.clone())
                    }
                };
                if let Some(name) = name {
                    labels.insert(id.clone(), name);
                }
            }
            Mention::Room(id) => {
                if let Some(room) = state.read(cx).rooms.iter().find(|room| room.id == *id) {
                    labels.insert(id.clone(), room.title().to_owned());
                }
            }
        }
    }
    let state = state.read(cx);
    MentionContext {
        own_user: state.own_user_id().map(str::to_owned),
        room: room_id.map(str::to_owned),
        label: Some(Rc::new(move |mention: &Mention| {
            let id = match mention {
                Mention::User(id) | Mention::Room(id) => id,
            };
            labels.get(id).cloned()
        })),
    }
}

/// The text of a message, with what clicking a mention in it does: a user opens
/// their profile card, a room opens (or offers to join) the room.
pub fn message_body<V: EventEmitter<MessageIntent>>(
    event: &EventItem,
    rich: &RichText,
    mentions: MentionContext,
    theme: &Theme,
    cx: &mut Context<V>,
) -> AnyElement {
    let EventContent::Message { style, .. } = &event.content else {
        return div().into_any_element();
    };
    let view = cx.weak_entity();
    let labels = mentions.clone();
    let on_mention = move |mention: Mention, _: &mut gpui::Window, cx: &mut gpui::App| {
        let intent = match &mention {
            Mention::User(id) => MessageIntent::OpenProfile(UserRef {
                id: id.clone(),
                name: labels
                    .label_of(&mention, "")
                    .trim_start_matches('@')
                    .to_owned(),
                avatar_url: None,
            }),
            Mention::Room(id) => MessageIntent::OpenRoom(id.clone()),
        };
        view.update(cx, |_, cx| cx.emit(intent)).ok();
    };
    div()
        // The text takes the focus when it is selected, so that the copy and
        // escape keys reach it.
        .key_context(SELECTION_CONTEXT)
        .track_focus(&rich.selection().focus_handle(cx))
        .on_action(|_: &CopySelection, _, cx| {
            if !copy_active(cx) {
                cx.propagate();
            }
        })
        .on_action(|_: &ClearSelection, _, cx| {
            if !clear_active(cx) {
                cx.propagate();
            }
        })
        .when(rich.emoji_only(), |el| {
            el.text_size(px(JUMBO_EMOJI_SIZE))
                .line_height(px(JUMBO_LINE_HEIGHT))
        })
        .when(*style == MessageStyle::Notice, |el| {
            el.text_color(theme.muted_foreground)
        })
        // Emotes: the name in bold, all of it in green italics.
        .when(*style == MessageStyle::Emote, |el| {
            el.text_color(theme.success).italic()
        })
        .child(rich_text_element_in(rich, theme, mentions, on_mention))
        .into_any_element()
}
