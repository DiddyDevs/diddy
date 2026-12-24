//! Messages on a phone: bubbles, the user's own on the right in the tint colour.

use diddy_core::{EventItem, ItemKind, ReplyPreview, ReplyState, TimelineFilter, TimelineItem};
use gpui::prelude::*;
use gpui::{AnyElement, App, Context, ElementId, EventEmitter, FontWeight, SharedString, div, px};

use crate::components::{Avatar, h_flex, v_flex};
use crate::state::AppState;
use crate::theme::{Theme, font_size, fs};

use crate::timeline_model::is_group_start;
use crate::views::message_actions::{
    self as actions, ActionHandler, MessageAction, MessageIntent, QuoteKind,
};

/// The avatar beside the last bubble of a group, and its column.
const AVATAR: f32 = 28.;
const GUTTER: f32 = 36.;
const RADIUS: f32 = 18.;
/// The corners between two bubbles of one group.
const TUCKED: f32 = 6.;

/// Where a message stands on the screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::views) struct Place {
    pub own: bool,
    pub first: bool,
    pub last: bool,
    /// More than two people are here, so it says who wrote it.
    pub names: bool,
}

impl Place {
    /// The place of the event at `ix`, which is the `first` of its group. `None` where messages
    /// are not bubbles.
    pub fn of(
        ix: usize,
        event: &EventItem,
        first: bool,
        items: &[TimelineItem],
        filter: &TimelineFilter,
        cx: &App,
    ) -> Option<Self> {
        let state = AppState::global(cx);
        let state = state.read(cx);
        if !state.phone {
            return None;
        }
        let next = (ix + 1..items.len())
            .find(|&next| !matches!(&items[next].kind, ItemKind::Event(e) if !filter.shows(e)));
        Some(Self {
            own: state.own_user_id() == Some(event.sender.id.as_str()),
            first,
            last: next.is_none_or(|next| is_group_start(items, next, filter)),
            names: !state.selected_room().is_some_and(|room| room.is_direct),
        })
    }

    /// The corners of the bubble, clockwise from the top left: tucked in where the next bubble
    /// of the group is.
    pub fn corners(self) -> [f32; 4] {
        let top = if self.first { RADIUS } else { TUCKED };
        let bottom = if self.last { RADIUS } else { TUCKED };
        if self.own {
            [RADIUS, top, bottom, RADIUS]
        } else {
            [top, RADIUS, RADIUS, bottom]
        }
    }
}

/// The colours inside the user's own bubble.
pub(in crate::views) fn own_colours(theme: &Theme) -> Theme {
    let text = theme.primary_foreground;
    Theme {
        foreground: text,
        muted_foreground: text.opacity(0.75),
        link: text,
        surface_variant: text.opacity(0.18),
        surface_variant_on: text,
        surface_variant_line: gpui::transparent_black(),
        primary_container: text.opacity(0.2),
        primary_on_container: text,
        selection: text.opacity(0.35),
        ..theme.clone()
    }
}

pub(in crate::views) struct Parts {
    pub body: AnyElement,
    /// The body is text and gets a bubble; pictures and cards have their own frame.
    pub bubble: bool,
    pub link_cards: Option<AnyElement>,
    pub quote: Option<AnyElement>,
    pub chips: Option<AnyElement>,
    pub thread: Option<AnyElement>,
    pub not_sent: Option<AnyElement>,
    /// Beside the bubble, on the side towards the middle.
    pub mark: Option<AnyElement>,
    pub time: String,
}

/// The message without its row: who, the bubble and what hangs under it.
pub(in crate::views) fn message<V: EventEmitter<MessageIntent>>(
    ix: usize,
    event: &EventItem,
    place: Place,
    parts: Parts,
    theme: &Theme,
    cx: &mut Context<V>,
) -> AnyElement {
    let Place {
        own, last, names, ..
    } = place;
    let [top_left, top_right, bottom_right, bottom_left] = place.corners();
    let body = if parts.bubble {
        let (fill, text) = if own {
            (theme.primary, theme.primary_foreground)
        } else {
            (theme.surface_variant, theme.foreground)
        };
        v_flex()
            .max_w_full()
            .min_w_0()
            .px(px(12.))
            .py(px(7.))
            .rounded_tl(px(top_left))
            .rounded_tr(px(top_right))
            .rounded_br(px(bottom_right))
            .rounded_bl(px(bottom_left))
            .bg(fill)
            .text_color(text)
            .child(parts.body)
            .into_any_element()
    } else {
        parts.body
    };
    let body = match parts.mark {
        Some(mark) => {
            let body = v_flex().min_w_0().child(body).into_any_element();
            let pair = if own { [mark, body] } else { [body, mark] };
            h_flex()
                .items_center()
                .max_w_full()
                .min_w_0()
                .gap(px(4.))
                .children(pair)
                .into_any_element()
        }
        None => body,
    };
    let name = (names && !own && place.first).then(|| {
        div()
            .pl(px(12.))
            .pb(px(2.))
            .max_w_full()
            .truncate()
            .text_size(fs(font_size::CAPTION2))
            .line_height(fs(14.))
            .text_color(theme.muted_foreground)
            .child(event.sender.name.clone())
    });
    let time = last.then(|| {
        div()
            .px(px(12.))
            .pt(px(2.))
            .text_size(fs(font_size::CAPTION2 - 1.))
            .line_height(fs(14.))
            .text_color(theme.muted_foreground)
            .child(parts.time)
    });
    let column = v_flex()
        .min_w_0()
        // The other side stays free, so that one sees whose it is.
        .max_w(gpui::relative(if own { 0.8 } else { 0.84 }))
        .map(|el| {
            if own {
                el.items_end()
            } else {
                el.items_start()
            }
        })
        .children(name)
        .children(parts.quote)
        .child(body)
        .children(parts.link_cards)
        .children(parts.chips)
        .children(parts.thread)
        .children(parts.not_sent)
        .children(time);
    let avatar = (names && !own).then(|| {
        let picture = last.then(|| {
            actions::sender_link(
                ElementId::named_usize("sender-avatar", ix),
                &event.sender,
                cx,
            )
            .size(px(AVATAR))
            .child(
                Avatar::new(event.sender.name.clone())
                    .seed(event.sender.id.clone())
                    .image(event.sender.avatar_url.clone())
                    .size(px(AVATAR)),
            )
        });
        div()
            .w(px(GUTTER))
            .flex_none()
            // Level with the bubble, above the time.
            .pb(fs(16.))
            .children(picture)
    });
    h_flex()
        .w_full()
        .items_end()
        .when(own, |el| el.justify_end())
        .children(avatar)
        .child(column)
        .into_any_element()
}

/// What a reply answers: a small outlined bubble above it.
pub(in crate::views) fn quote(
    ix: usize,
    reply: &ReplyPreview,
    kind: QuoteKind,
    handler: &ActionHandler,
    theme: &Theme,
) -> AnyElement {
    let (who, text) = match &reply.state {
        ReplyState::Ready {
            sender, snippet, ..
        } => (sender.clone(), snippet.clone()),
        ReplyState::Loading => (String::new(), diddy_i18n::t!("Loading…").to_owned()),
        ReplyState::Unavailable => (
            String::new(),
            diddy_i18n::t!("Original message not available").to_owned(),
        ),
    };
    let (event_id, handler) = (reply.event_id.clone(), handler.clone());
    v_flex()
        .id(ElementId::named_usize("reply-quote", ix))
        .max_w_full()
        .min_w_0()
        .mb(px(3.))
        .px(px(12.))
        .py(px(6.))
        .rounded(px(RADIUS))
        .border_1()
        .border_color(theme.border)
        .text_size(fs(font_size::CAPTION))
        .line_height(fs(16.))
        .text_color(theme.muted_foreground)
        .cursor_pointer()
        .when(!who.is_empty(), |el| {
            el.child(
                div()
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(who),
            )
        })
        .child(div().line_clamp(2).child(SharedString::from(text)))
        .on_click(move |_, window, cx| {
            let action = match kind {
                QuoteKind::Reply => MessageAction::ScrollTo(event_id.clone()),
                QuoteKind::Thread => MessageAction::OpenThread,
            };
            handler(action, window, cx)
        })
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bubbles_of_a_group_tuck_in_on_the_side_of_their_sender() {
        let place = |own, first, last| Place {
            own,
            first,
            last,
            names: true,
        };
        assert_eq!(place(true, true, true).corners(), [RADIUS; 4]);
        assert_eq!(
            place(true, false, false).corners(),
            [RADIUS, TUCKED, TUCKED, RADIUS]
        );
        assert_eq!(
            place(false, true, false).corners(),
            [RADIUS, RADIUS, RADIUS, TUCKED]
        );
        assert_eq!(
            place(false, false, true).corners(),
            [TUCKED, RADIUS, RADIUS, RADIUS]
        );
    }
}
