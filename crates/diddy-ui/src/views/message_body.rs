//! The text of a message in the timeline and the thread panel: parsed once,
//! emotes with the sender's name, the "(edited)" note, emoji-only messages,
//! and mentions labelled with names and opening a profile or room on click.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use diddy_core::{EventContent, EventItem, MessageStyle, UserRef};
use gpui::prelude::*;
use gpui::{AnyElement, Context, EventEmitter, div};

use super::message_actions::MessageIntent;
use crate::components::InputCopy;
use crate::link_card_model::card_urls;
use crate::message_model::BodySource;
use crate::rich_text::{
    ClearSelection, CopySelection, EDITED_NOTE, EndRoom, Mention, MentionContext, RichText,
    SELECTION_CONTEXT, clear_active, copy_active, rich_text_element,
};
use crate::state::AppState;
use crate::theme::{Theme, fs};
use crate::timeline_model::TEXT_MEASURE;

/// How large the emoji of a text of nothing else are.
pub const JUMBO_EMOJI_SIZE: f32 = 32.;
/// How high their line is for that.
const JUMBO_LINE: f32 = 42. / 32.;

/// How a view shows the text of a message.
pub struct TextLook {
    /// The room to leave after its last line.
    pub end: Option<EndRoom>,
    /// How large the emoji of a text of nothing else are.
    pub jumbo: f32,
}

impl Default for TextLook {
    fn default() -> Self {
        Self {
            end: None,
            jumbo: JUMBO_EMOJI_SIZE,
        }
    }
}

/// Parsed rich text and extracted link-card URLs cached for one message.
#[derive(Clone)]
pub struct CachedBody {
    pub rich: Rc<RichText>,
    pub card_urls: Rc<[String]>,
}

/// Texts kept besides the ones on screen, for scrolling back and forth. One
/// that was scrolled away longer ago is parsed again.
const KEPT_OFF_SCREEN: usize = 150;

struct Body {
    source: BodySource,
    cached: CachedBody,
    /// The frame that drew it last.
    drawn: u64,
}

/// Parsed message texts by timeline item id. Keeps revealed spoilers and the
/// state of code blocks across frames; a changed text is parsed again.
#[derive(Default)]
pub struct Bodies {
    bodies: HashMap<String, Body>,
    frame: u64,
}

impl Bodies {
    pub fn clear(&mut self) {
        self.bodies.clear();
    }

    pub fn len(&self) -> usize {
        self.bodies.len()
    }

    /// Call when the view that draws the texts renders. A text that the last
    /// frame did not draw any more gives up its shaped glyphs, which GPUI
    /// keeps for as long as somebody holds them.
    pub fn begin_frame(&mut self) {
        let last = self.frame;
        for body in self.bodies.values() {
            if body.drawn + 1 == last {
                body.cached.rich.selection().scrolled_away();
            }
        }
        self.frame += 1;
        self.trim(last);
    }

    /// Forgets the texts drawn longest ago, but none the reader did something
    /// to: a spoiler clicked open would be closed again.
    fn trim(&mut self, last: u64) {
        let mut away: Vec<(u64, String)> = self
            .bodies
            .iter()
            .filter(|(_, body)| body.drawn < last && !body.cached.rich.touched())
            .map(|(id, body)| (body.drawn, id.clone()))
            .collect();
        // Not one by one on every frame of a scroll.
        if away.len() <= KEPT_OFF_SCREEN * 2 {
            return;
        }
        away.sort_unstable_by_key(|(drawn, _)| std::cmp::Reverse(*drawn));
        for (_, id) in away.drain(KEPT_OFF_SCREEN..) {
            self.bodies.remove(&id);
        }
    }

    /// The room is left: only the texts of `kept` stay, without their glyphs.
    pub fn leave(&mut self, kept: &HashSet<&str>) {
        self.bodies.retain(|id, _| kept.contains(id.as_str()));
        for body in self.bodies.values() {
            body.cached.rich.selection().scrolled_away();
        }
    }

    /// The items have other ids now, from the first to the second of each pair.
    pub fn rename(&mut self, ids: &[(&str, &str)]) {
        // Taken out first: the ids are numbers, and one may be another's from before.
        let bodies: Vec<_> = ids
            .iter()
            .map(|(old, _)| self.bodies.remove(*old))
            .collect();
        for ((_, new), body) in ids.iter().zip(bodies) {
            match body {
                Some(body) => self.bodies.insert((*new).to_owned(), body),
                None => self.bodies.remove(*new),
            };
        }
    }

    /// Whether one of the texts mentions `user_id`.
    pub fn mention(&self, user_id: &str) -> bool {
        self.bodies.values().any(|body| {
            body.cached
                .rich
                .mentions()
                .iter()
                .any(|mention| matches!(mention, Mention::User(id) if id.as_str() == user_id))
        })
    }

    /// The parsed text and extracted card URLs of `event`, or `None` if it is
    /// no text message.
    pub fn get_cached(&mut self, id: &str, event: &EventItem) -> Option<CachedBody> {
        let note = diddy_i18n::text(EDITED_NOTE);
        if let Some(body) = self.bodies.get_mut(id)
            && body.source.is_of(event, note)
        {
            body.drawn = self.frame;
            return Some(body.cached.clone());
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
        } else if rich.is_blank() {
            // An empty bubble looks like a mistake of ours.
            rich = RichText::default().with_note(diddy_i18n::t!("Empty message"));
        }
        if *edited {
            rich = rich.with_note(note);
        }
        let cached = CachedBody {
            rich: Rc::new(rich),
            card_urls: Rc::from(card_urls(&event.content)),
        };
        if let Some(source) = BodySource::of(event, note) {
            let body = Body {
                source,
                cached: cached.clone(),
                drawn: self.frame,
            };
            self.bodies.insert(id.to_owned(), body);
        }
        Some(cached)
    }

    /// The parsed text of `event`, or `None` if it is no text message.
    pub fn get(&mut self, id: &str, event: &EventItem) -> Option<Rc<RichText>> {
        self.get_cached(id, event).map(|cached| cached.rich)
    }
}

/// Who reads the message and the names of what it mentions: members by the name
/// of their newest message (via `sender_name`) or their profile, rooms by their
/// name. Skips all allocations when the message has no mentions.
pub fn mention_context<'a, V>(
    rich: &RichText,
    sender_name: impl Fn(&str) -> Option<&'a str>,
    room_id: Option<&str>,
    cx: &mut Context<V>,
) -> MentionContext {
    let mentions = rich.mentions();
    if mentions.is_empty() {
        return MentionContext::default();
    }
    let state = AppState::global(cx);
    let mut labels: HashMap<String, String> = HashMap::with_capacity(mentions.len());
    for mention in mentions {
        match mention {
            Mention::User(id) => {
                let name = match sender_name(id) {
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
            Mention::Room(link) => {
                if let Some(room) = state.read(cx).mentioned_room(&link.room) {
                    labels.insert(link.room.clone(), room.title().to_owned());
                }
            }
        }
    }
    let state = state.read(cx);
    MentionContext {
        own_user: state.own_user_id().map(str::to_owned),
        room: room_id.map(str::to_owned),
        room_alias: room_id
            .and_then(|id| state.mentioned_room(id))
            .and_then(|room| room.alias.clone()),
        label: Some(Rc::new(move |mention: &Mention| {
            let id = match mention {
                Mention::User(id) => id,
                Mention::Room(link) => &link.room,
            };
            labels.get(id).cloned()
        })),
    }
}

/// What a mention leads to: a user to their profile card, a room (or a message
/// in it) is opened or offered to join.
pub fn intent_of(mention: Mention, labels: &MentionContext) -> MessageIntent {
    match mention {
        Mention::User(ref id) => MessageIntent::OpenProfile(UserRef {
            id: id.clone(),
            name: labels
                .label_of(&mention, "")
                .trim_start_matches('@')
                .to_owned(),
            avatar_url: None,
        }),
        Mention::Room(link) => MessageIntent::OpenRoom(link),
    }
}

/// What clicking a mention does, see [`intent_of`].
pub fn on_mention<V: EventEmitter<MessageIntent>>(
    labels: MentionContext,
    cx: &mut Context<V>,
) -> impl Fn(Mention, &mut gpui::Window, &mut gpui::App) + 'static {
    let view = cx.weak_entity();
    move |mention, _, cx| {
        let intent = intent_of(mention, &labels);
        view.update(cx, |_, cx| cx.emit(intent)).ok();
    }
}

/// The text of a message, with [`on_mention`] for the people and rooms in it.
pub fn message_body<V: EventEmitter<MessageIntent>>(
    event: &EventItem,
    rich: &RichText,
    mentions: MentionContext,
    look: TextLook,
    theme: &Theme,
    cx: &mut Context<V>,
) -> AnyElement {
    let EventContent::Message { style, .. } = &event.content else {
        return div().into_any_element();
    };
    let on_mention = on_mention(mentions.clone(), cx);
    div()
        .max_w(fs(TEXT_MEASURE))
        // The text takes the focus when it is selected, so that the copy and
        // escape keys reach it.
        .key_context(SELECTION_CONTEXT)
        .track_focus(&rich.selection().focus_handle(cx))
        .on_action(|_: &CopySelection, _, cx| {
            if !copy_active(cx) {
                cx.propagate();
            }
        })
        // The same from the menu bar of macOS.
        .on_action(|_: &InputCopy, _, cx| {
            if !copy_active(cx) {
                cx.propagate();
            }
        })
        .on_action(|_: &ClearSelection, _, cx| {
            if !clear_active(cx) {
                cx.propagate();
            }
        })
        .when(rich.lone_emoji() > 0, |el| {
            el.text_size(fs(look.jumbo))
                .line_height(fs(look.jumbo * JUMBO_LINE))
        })
        .when(*style == MessageStyle::Notice, |el| {
            el.text_color(theme.muted_foreground)
        })
        // Emotes: the name in bold, all of it in italics.
        .when(*style == MessageStyle::Emote, |el| el.italic())
        .child(rich_text_element(
            rich, theme, mentions, on_mention, look.end,
        ))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use diddy_core::ItemKind;

    use super::*;
    use crate::message_model::tests::event;

    fn draw(bodies: &mut Bodies, ids: std::ops::Range<usize>) {
        bodies.begin_frame();
        for id in ids {
            let item = event(&id.to_string(), false, false);
            let ItemKind::Event(event) = &item.kind else {
                panic!("no message");
            };
            bodies.get(&item.id, event).expect("a text");
        }
    }

    #[test]
    fn a_long_scroll_keeps_the_texts_near_the_screen() {
        let mut bodies = Bodies::default();
        for top in 0..2000 {
            draw(&mut bodies, top..top + 20);
        }
        assert!(bodies.len() <= 2 * KEPT_OFF_SCREEN + 40, "{}", bodies.len());
        for near in 2000 - KEPT_OFF_SCREEN / 2..2019 {
            assert!(bodies.bodies.contains_key(&near.to_string()), "{near}");
        }
    }

    #[test]
    fn a_left_room_keeps_only_the_texts_it_shows_again() {
        let mut bodies = Bodies::default();
        draw(&mut bodies, 0..10);
        bodies.leave(&HashSet::from(["3", "4", "77"]));
        let mut left: Vec<_> = bodies.bodies.keys().map(String::as_str).collect();
        left.sort_unstable();
        assert_eq!(left, ["3", "4"]);
    }

    #[test]
    fn texts_stay_with_their_messages_when_those_are_counted_anew() {
        let mut bodies = Bodies::default();
        draw(&mut bodies, 0..4);
        let text = |bodies: &Bodies, id: &str| {
            let body = bodies.bodies.get(id)?;
            Some(Rc::as_ptr(&body.cached.rich))
        };
        let [first, second] = ["1", "2"].map(|id| text(&bodies, id));
        assert!(first.is_some());
        // One takes the place of the other, and one was never read.
        bodies.rename(&[("1", "2"), ("2", "3"), ("9", "0")]);
        assert_eq!(text(&bodies, "2"), first);
        assert_eq!(text(&bodies, "3"), second);
        assert_eq!(text(&bodies, "1"), None);
        assert_eq!(text(&bodies, "0"), None);
    }
}
