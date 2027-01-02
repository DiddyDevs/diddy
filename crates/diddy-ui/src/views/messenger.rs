//! Draws a message of the Messenger layout, in a room and in a thread: a
//! bubble on the side of whoever wrote it, with the quote, the name and the
//! time in it. The rules are in `messenger_model`.

use diddy_core::{EventContent, EventItem, ReplyPreview, RoomSenders, TrustWarning, UserRef};
use gpui::prelude::*;
use gpui::{
    AnyElement, App, Context, Corners, ElementId, EventEmitter, FontWeight, Hsla, Pixels, Role,
    SharedString, div, px, relative,
};

use super::media_message::{self, CaptionPlace};
use super::message_actions::{
    ActionHandler, MessageAction, MessageIntent, QuoteKind, quoted, sender_link,
};
use super::timeline::{Lift, full_time_tooltip, sender};
use super::trust_mark;
use crate::components::{Avatar, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::messenger_model::{self as model, BarPlace, Delivery, Frame, Shape, StampPlace};
use crate::moving_layer_model::Depth;
use crate::rich_text::{EndRoom, RichText};
use crate::theme::{Theme, font_size, fs, radius};
use crate::timeline_model::{BUBBLE_SIDE, Columns};
use diddy_i18n::tc;

/// Above and below a text in its bubble.
const TEXT_EDGE: f32 = 6.;
/// The corners of a bubble, and the one that points to its side.
const CORNER: Pixels = radius::PANEL;
const POINT: Pixels = px(4.);
/// Text under and over a picture lines up with that of other bubbles.
const CAPTION_SIDE: f32 = BUBBLE_SIDE - model::MEDIA_EDGE;
const TICK: f32 = 14.;
const TICK_GAP: f32 = 3.;
/// Between the last word and the time.
const STAMP_GAP: f32 = 8.;

/// What a view knows about a message before it draws the parts.
#[derive(Clone, Copy)]
pub(super) struct Place {
    pub shape: Shape,
    pub frame: Frame,
    /// How wide the message gets at most.
    pub most: f32,
    /// How large the emoji are, if the text is nothing else.
    pub jumbo: f32,
    /// An editor takes all of that.
    wide: bool,
    /// What stays free beside the widest bubble.
    free: f32,
    columns: Columns,
}

/// What a [`Place`] depends on besides the message.
#[derive(Clone, Copy)]
pub(super) struct Room {
    pub direct: bool,
    /// How wide the messages of the room or thread are.
    pub width: f32,
    pub columns: Columns,
    /// A phone, or the panel of a thread.
    pub narrow: bool,
}

impl Place {
    /// `emoji`: how many the text is, if it is nothing else. `edited`: an editor is open.
    pub fn new(
        event: &EventItem,
        group_start: bool,
        emoji: usize,
        edited: bool,
        room: Room,
    ) -> Self {
        let shape = model::shape(event.is_own, group_start, room.direct);
        let most = model::widest_bubble(room.width, shape, room.columns, room.narrow);
        let column = if shape.column {
            model::avatar_column(room.columns)
        } else {
            0.
        };
        Self {
            shape,
            frame: model::frame(event, emoji > 0, edited),
            jumbo: model::emoji_size(emoji),
            most,
            wide: edited,
            free: model::row_room(room.width, room.narrow) - column - most,
            columns: room.columns,
        }
    }

    pub fn widest_content(&self, marked: bool) -> f32 {
        model::widest_content(self.most, self.frame, marked)
    }

    pub fn bar(&self) -> BarPlace {
        model::bar_place(self.free)
    }

    /// Where the time goes. `text` is what the message ends with, if that is a
    /// text; `widest` is [`Self::widest_content`].
    pub fn stamp_place(
        &self,
        event: &EventItem,
        text: Option<&RichText>,
        widest: f32,
        cx: &mut App,
    ) -> StampPlace {
        let (ends, picture) = match &event.content {
            EventContent::Media(media) => (
                media_message::ends_in_a_line(media, cx),
                media_message::lone_picture(media, widest, cx),
            ),
            _ => (text.is_some_and(RichText::ends_in_a_line), None),
        };
        model::stamp_place(self.frame, ends, picture)
    }
}

/// How the caption of a picture, or the text itself, makes room for the time.
pub(super) fn caption(stamp: Option<&(StampPlace, Stamp)>) -> CaptionPlace {
    CaptionPlace {
        side: CAPTION_SIDE,
        end: stamp
            .filter(|(at, _)| *at == StampPlace::InText)
            .map(|(_, stamp)| stamp.room()),
    }
}

/// The picture of who wrote a group of messages.
pub(super) fn picture<V: EventEmitter<MessageIntent>>(
    id: ElementId,
    sender: &UserRef,
    columns: Columns,
    cx: &mut Context<V>,
) -> AnyElement {
    let size = px(model::avatar(columns));
    sender_link(id, sender, cx)
        .size(size)
        .child(
            Avatar::new(sender.name.clone())
                .seed(sender.id.clone())
                .place(crate::avatar_motion_model::AvatarPlace::Chat)
                .image(sender.avatar_url.clone())
                .size(size),
        )
        .into_any_element()
}

/// The time of a message and how far it has come.
pub(super) struct Stamp {
    pub id: ElementId,
    pub label: SharedString,
    pub timestamp_ms: u64,
    pub delivery: Option<Delivery>,
}

impl Stamp {
    /// The room a text leaves for it.
    pub fn room(&self) -> EndRoom {
        let tick = self.delivery.map_or(0., |_| TICK + TICK_GAP);
        EndRoom {
            text: self.label.clone(),
            size: font_size::CAPTION2,
            extra: STAMP_GAP + tick,
        }
    }

    /// `ground` is the colour of the bubble there is or would be.
    fn render(self, place: StampPlace, ground: Hsla, theme: &Theme) -> AnyElement {
        let on_picture = place == StampPlace::OnPicture;
        let (quiet, read) = if on_picture {
            (gpui::white(), gpui::hsla(213. / 360., 1., 0.8, 1.))
        } else {
            (theme.foreground.opacity(0.6), theme.link)
        };
        let timestamp_ms = self.timestamp_ms;
        let tick = self.delivery.map(|delivery| {
            let (glyph, color, label) = match delivery {
                Delivery::Sending => (Icon::Clock, quiet, tc!("message", "Sending")),
                Delivery::Sent => (Icon::Check, quiet, tc!("message", "Sent")),
                Delivery::Read => (Icon::CheckTwice, read, tc!("message", "Read")),
            };
            div()
                .id("delivery")
                .flex_none()
                .role(Role::Image)
                .aria_label(SharedString::from(label))
                .child(icon(glyph, px(TICK)).color(color))
        });
        h_flex()
            .id(self.id)
            .flex_none()
            .gap(px(TICK_GAP))
            .text_size(fs(font_size::CAPTION2))
            .line_height(fs(14.))
            .font_weight(FontWeight::NORMAL)
            .text_color(quiet)
            .whitespace_nowrap()
            .when(on_picture, |el| {
                el.px(px(7.))
                    .py(px(2.))
                    .rounded_full()
                    .bg(gpui::black().opacity(0.5))
            })
            .when(place == StampPlace::Beside, |el| {
                el.px(px(7.)).py(px(2.)).rounded_full().bg(ground)
            })
            .tooltip(move |_, cx| full_time_tooltip(timestamp_ms, cx))
            .child(self.label)
            .children(tick)
            .into_any_element()
    }
}

/// The message that is answered, in the bubble of the answer. `ground` is the
/// colour of that bubble and `theme` the one inside it.
#[allow(clippy::too_many_arguments)]
pub(super) fn quote(
    row: usize,
    reply: ReplyPreview,
    trust: Option<TrustWarning>,
    kind: QuoteKind,
    senders: &RoomSenders,
    handler: &ActionHandler,
    ground: Hsla,
    theme: &Theme,
    cx: &App,
) -> AnyElement {
    let room = super::message_actions::quoted_room(&reply, cx);
    let (said, click) = quoted(reply);
    let color = sender::name_colour(&said.who_id, senders, cx, theme).unwrap_or(theme.link);
    let color = model::legible(color, ground, theme.dark);
    let name_style = super::styled_name::name_style_of(
        crate::state::AppState::global(cx)
            .read(cx)
            .profile(&said.who_id),
        cx,
    );
    let thread = kind == QuoteKind::Thread;
    let handler = handler.clone();
    let muted = theme.muted_foreground;
    let hover = theme.foreground.opacity(0.12);
    h_flex()
        .id(ElementId::NamedInteger("reply-quote".into(), row as u64))
        .items_stretch()
        .min_w_0()
        .rounded(radius::CONTROL)
        .bg(theme.foreground.opacity(0.07))
        .hover(move |style| style.bg(hover))
        .cursor_pointer()
        .text_size(fs(font_size::BODY))
        .line_height(fs(18.))
        .child(
            div()
                .flex_none()
                .w(px(4.))
                .rounded_l(radius::CONTROL)
                .bg(color),
        )
        .child(
            v_flex()
                .min_w_0()
                .px(px(8.))
                .py(px(4.))
                .when(thread || !said.who.is_empty(), |el| {
                    el.child(
                        h_flex()
                            .min_w_0()
                            .gap(px(4.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(color)
                            .when(thread, |el| {
                                el.child(icon(Icon::Thread, px(12.)))
                                    .child(div().flex_none().child(diddy_i18n::t!("Thread")))
                            })
                            .when(!said.who.is_empty(), |el| {
                                el.child(div().min_w_0().truncate().child(
                                    super::styled_name::styled_name(said.who, &name_style, None),
                                ))
                            })
                            .children(room.map(|room| {
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .font_weight(FontWeight::NORMAL)
                                    .text_color(muted)
                                    .child(format!("· {room}"))
                            }))
                            .children(trust_mark::sign(
                                ElementId::NamedInteger("reply-quote-trust".into(), row as u64),
                                trust,
                                theme,
                            )),
                    )
                })
                .child(
                    div()
                        .min_w_0()
                        .line_clamp(2)
                        .text_ellipsis()
                        .text_color(theme.foreground.opacity(0.75))
                        .child(said.text),
                ),
        )
        .on_click(move |_, window, cx| {
            let action = if thread {
                MessageAction::OpenThread
            } else {
                click.clone()
            };
            handler(action, window, cx)
        })
        .into_any_element()
}

/// The parts of a message, each drawn already.
pub(super) struct Parts {
    pub place: Place,
    /// Of the sender, if the message introduces them.
    pub picture: Option<AnyElement>,
    pub name: Option<AnyElement>,
    pub quote: Option<AnyElement>,
    pub body: AnyElement,
    /// The previews of its links.
    pub cards: Option<AnyElement>,
    pub stamp: Option<(StampPlace, Stamp)>,
    /// The mark of a message nobody vouches for.
    pub mark: Option<AnyElement>,
    /// The action bar, or what notes its place.
    pub bar: Option<AnyElement>,
    /// Reactions, the thread and why it was not sent.
    pub below: Vec<AnyElement>,
    /// It mentions or answers us among several people.
    pub for_me: bool,
    /// Of a picture that moves under the messages: the bubble goes with it.
    pub lift: Option<Lift>,
}

/// A whole message, as wide as its row.
pub(super) fn message(parts: Parts, theme: &Theme) -> AnyElement {
    let Parts {
        place,
        picture,
        name,
        quote,
        body,
        cards,
        stamp,
        mark,
        bar,
        below,
        for_me,
        lift,
    } = parts;
    let Shape {
        own,
        column,
        points,
        ..
    } = place.shape;
    let bubble = bubble(
        place,
        name,
        quote,
        body,
        cards,
        stamp,
        points,
        for_me,
        &model::inside(theme, own),
        model::fill(theme, own),
        lift,
    );
    let bubble = div()
        .relative()
        .min_w_0()
        .max_w(px(model::beside_mark(place.most, mark.is_some())))
        .when(place.wide, |el| el.w(px(place.most)))
        .child(bubble)
        .children(bar.map(|bar| bar_at(bar, place.bar(), own)));
    let (before, after) = if own { (mark, None) } else { (None, mark) };
    let message = v_flex()
        .min_w_0()
        .max_w(px(place.most))
        .map(|el| {
            if own {
                el.items_end()
            } else {
                el.items_start()
            }
        })
        .child(
            h_flex()
                .max_w_full()
                .gap(px(6.))
                .children(before)
                .child(bubble)
                .children(after),
        )
        .children(below);
    h_flex()
        .w_full()
        .max_w(px(model::row_room(f32::MAX, false)))
        .mx_auto()
        .items_start()
        .when(own, |el| el.justify_end())
        .when(column, |el| {
            el.child(
                div()
                    .flex_none()
                    .w(px(model::avatar_column(place.columns)))
                    .children(picture),
            )
        })
        .child(message)
        .into_any_element()
}

fn bar_at(bar: AnyElement, place: BarPlace, own: bool) -> AnyElement {
    let at = div().absolute().child(bar);
    match (place, own) {
        (BarPlace::Beside { .. }, true) => at.top_0().right(relative(1.)).mr(px(6.)),
        (BarPlace::Beside { .. }, false) => at.top_0().left(relative(1.)).ml(px(6.)),
        (BarPlace::Above, true) => at.top(px(-24.)).right_0(),
        (BarPlace::Above, false) => at.top(px(-24.)).left_0(),
    }
    .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn bubble(
    place: Place,
    name: Option<AnyElement>,
    quote: Option<AnyElement>,
    body: AnyElement,
    cards: Option<AnyElement>,
    stamp: Option<(StampPlace, Stamp)>,
    points: bool,
    for_me: bool,
    theme: &Theme,
    fill: Hsla,
    lift: Option<Lift>,
) -> AnyElement {
    let own = place.shape.own;
    let frame = place.frame;
    let name = name.map(|name| {
        div()
            .min_w_0()
            .text_size(fs(font_size::BODY))
            .line_height(fs(18.))
            .when(frame == Frame::Media, |el| {
                el.px(px(CAPTION_SIDE)).pb(px(2.))
            })
            .child(name)
    });
    let quote = quote.map(|quote| {
        div()
            .min_w_0()
            .pb(px(4.))
            // Closer to the edge than the text.
            .when(frame == Frame::Text, |el| {
                el.mx(px(TEXT_EDGE - BUBBLE_SIDE))
            })
            .child(quote)
    });
    let stamp = stamp.map(|(at, stamp)| (at, stamp.render(at, fill, theme)));
    // With the cards of links below the text, the time comes last.
    let (after, corner) = match stamp {
        Some((StampPlace::After | StampPlace::Beside, stamp)) => (Some(stamp), None),
        Some((at, stamp)) => (None, Some((at, stamp))),
        None => (None, None),
    };
    let content = if frame == Frame::Loose {
        h_flex()
            .min_w_0()
            .items_end()
            .gap(px(6.))
            .child(div().min_w_0().child(body))
            .children(after.map(|stamp| div().flex_none().pb(px(4.)).child(stamp)))
    } else if frame == Frame::Text && cards.is_none() {
        h_flex()
            .min_w_0()
            .flex_wrap()
            .items_end()
            .gap_x(px(STAMP_GAP))
            .child(div().min_w_0().max_w_full().child(body))
            .children(after.map(|stamp| div().ml_auto().child(stamp)))
    } else {
        let below = |stamp| {
            div()
                .pt(px(2.))
                .when(own || frame != Frame::Bare, |el| el.self_end())
                .when(frame == Frame::Media, |el| {
                    el.px(px(CAPTION_SIDE)).pb(px(1.))
                })
                .child(stamp)
        };
        v_flex()
            .min_w_0()
            .child(body)
            .children(cards)
            .children(after.map(below))
    };
    let edge = |place: StampPlace| match place {
        StampPlace::OnPicture => (6., 6.),
        _ if frame == Frame::Media => (CAPTION_SIDE, 2.),
        _ => (0., 0.),
    };
    let content = div()
        .relative()
        .min_w_0()
        .child(content)
        .children(corner.map(|(at, stamp)| {
            let (right, bottom) = edge(at);
            div()
                .absolute()
                .right(px(right))
                .bottom(px(bottom))
                .child(stamp)
        }));
    v_flex()
        .min_w_0()
        .children(name)
        .children(quote)
        .child(content)
        .when(matches!(frame, Frame::Text | Frame::Media), |el| {
            let el = match &lift {
                // The fill would cover the picture that moves under the messages.
                Some(lift) => {
                    let mut corners = Corners::all(CORNER);
                    match (points, own) {
                        (false, _) => {}
                        (true, true) => corners.top_right = POINT,
                        (true, false) => corners.top_left = POINT,
                    }
                    el.relative()
                        .child(lift.fill(Depth::Bubble, fill, corners, px(1.)))
                }
                None => el.bg(fill),
            };
            let el = el.rounded(CORNER).border_1().border_color(if for_me {
                theme.primary.opacity(0.65)
            } else {
                gpui::transparent_black()
            });
            match (points, own) {
                (false, _) => el,
                (true, true) => el.rounded_tr(POINT),
                (true, false) => el.rounded_tl(POINT),
            }
        })
        // The line around it is part of the edge.
        .when(frame == Frame::Text, |el| {
            el.px(px(BUBBLE_SIDE - 1.)).py(px(TEXT_EDGE - 1.))
        })
        .when(frame == Frame::Media, |el| el.p(px(model::MEDIA_EDGE - 1.)))
        // An editor fills the width there is.
        .when(
            !matches!(frame, Frame::Text | Frame::Media) && !place.wide,
            |el| {
                if own {
                    el.items_end()
                } else {
                    el.items_start()
                }
            },
        )
        .into_any_element()
}
