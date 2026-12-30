//! The rules of the Messenger layout: every message in a bubble, our own on the
//! right and those of the others on the left. `views/messenger.rs` draws it.

use diddy_core::settings::MessageLayout;
use diddy_core::{EventContent, EventItem, ItemKind, MediaKind, SendState, TimelineItem};
use gpui::Hsla;

use crate::profile_model::contrast_ratio;
use crate::theme::Theme;
use crate::timeline_model::{
    BUBBLE_SIDE, COMPOSER_COLUMN_WIDTH, Columns, MARK_WIDTH, MEDIA_MIN, widest_media,
};

pub fn is_on(layout: MessageLayout) -> bool {
    layout == MessageLayout::Messenger
}

/// Where a message stands and what comes with it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shape {
    /// Ours: on the right.
    pub own: bool,
    /// The column of pictures beside the messages of the others. In a direct
    /// chat there is only one of them, so nobody has to be told apart.
    pub column: bool,
    /// The sender's picture in that column and the name in the bubble.
    pub introduces: bool,
    /// The first bubble of a group points to its side with a square corner.
    pub points: bool,
}

pub fn shape(own: bool, group_start: bool, direct: bool) -> Shape {
    let column = !own && !direct;
    Shape {
        own,
        column,
        introduces: column && group_start,
        points: group_start,
    }
}

/// The picture of a sender. It is smaller than in the other layouts: the
/// bubble beside it says already where a message starts.
pub fn avatar(columns: Columns) -> f32 {
    (columns.avatar * 8. / 9.).round()
}

/// Between a picture and its bubble.
pub const AVATAR_GAP: f32 = 8.;

/// How wide the column of pictures is.
pub fn avatar_column(columns: Columns) -> f32 {
    avatar(columns) + AVATAR_GAP
}

/// The messages stay as close together as the composer below them is wide:
/// across a whole large window one would have to look for the answer.
pub const COLUMN_WIDTH: f32 = COMPOSER_COLUMN_WIDTH;

/// Left and right of the messages. A phone is `narrow`, and so is the panel of
/// a thread.
pub fn sides(narrow: bool) -> f32 {
    if narrow { 10. } else { 20. }
}

/// The room between the sides of a timeline of this width.
pub fn row_room(timeline: f32, narrow: bool) -> f32 {
    let most = if narrow { f32::MAX } else { COLUMN_WIDTH };
    timeline.min(most) - 2. * sides(narrow)
}

/// How wide a bubble gets at most. What stays free on the other side shows
/// whose message it is.
pub fn widest_bubble(timeline: f32, shape: Shape, columns: Columns, narrow: bool) -> f32 {
    let share = if narrow { 0.84 } else { 0.72 };
    let column = if shape.column {
        avatar_column(columns)
    } else {
        0.
    };
    ((row_room(timeline, narrow) - column) * share).max(MEDIA_MIN + 2. * BUBBLE_SIDE)
}

/// What is around the content of a message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Frame {
    /// A bubble with room around a text.
    Text,
    /// A bubble close around a picture, a video or a file.
    Media,
    /// No bubble: it has a frame of its own.
    Bare,
    /// Neither a bubble nor an edge: a sticker, or emoji alone.
    Loose,
}

/// `alone` is a text of nothing but emoji, `edited` a message that is being
/// edited, whose place an editor takes.
pub fn frame(event: &EventItem, alone: bool, edited: bool) -> Frame {
    if edited || event.card.is_some() {
        return Frame::Bare;
    }
    if alone {
        return Frame::Loose;
    }
    match &event.content {
        EventContent::Media(media) if media.kind == MediaKind::Sticker => Frame::Loose,
        EventContent::Media(_) => Frame::Media,
        EventContent::Poll(_) => Frame::Bare,
        _ => Frame::Text,
    }
}

/// Around a picture in its bubble.
pub const MEDIA_EDGE: f32 = 4.;

/// How wide a picture or a card is at most in a bubble of up to `most`.
pub fn widest_content(most: f32, frame: Frame, marked: bool) -> f32 {
    match frame {
        Frame::Text => widest_media(most, true, marked),
        Frame::Media => widest_media(most - 2. * MEDIA_EDGE, false, marked),
        Frame::Bare | Frame::Loose => widest_media(most, false, marked),
    }
}

/// How wide the bubble itself may be beside a mark.
pub fn beside_mark(most: f32, marked: bool) -> f32 {
    if marked { most - MARK_WIDTH } else { most }
}

/// Where the time of a message goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StampPlace {
    /// Into the corner, on the last line of the text, which leaves room for it.
    InText,
    /// Onto the lower corner of the picture.
    OnPicture,
    /// After the content: beside it if there is room, or below.
    After,
    /// On a small pill beside the lower edge, for what has no bubble to put it in.
    Beside,
}

/// A narrower picture would vanish behind the time.
const STAMP_ON_PICTURE: f32 = 120.;

/// `text_ends` says whether the message ends with a line of text (its own or a
/// caption), `picture` how wide the picture is that the message consists of.
pub fn stamp_place(frame: Frame, text_ends: bool, picture: Option<f32>) -> StampPlace {
    match frame {
        Frame::Text | Frame::Media if text_ends => StampPlace::InText,
        Frame::Media if picture.is_some_and(|width| width >= STAMP_ON_PICTURE) => {
            StampPlace::OnPicture
        }
        Frame::Loose => StampPlace::Beside,
        _ => StampPlace::After,
    }
}

/// How large emoji are that are the whole message: the fewer, the larger.
pub fn emoji_size(count: usize) -> f32 {
    match count {
        0 | 1 => 72.,
        2 => 56.,
        _ => 46.,
    }
}

/// How far one of our messages has come.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Delivery {
    Sending,
    Sent,
    /// Somebody else has read it.
    Read,
}

/// A missing receipt is also worth caching. Finding it took the whole timeline.
/// Invalidate whenever the items change, including replacements at the same index.
#[derive(Default)]
pub struct ReadPosition {
    cached: Option<(Option<String>, Option<usize>)>,
}

impl ReadPosition {
    pub fn invalidate(&mut self) {
        self.cached = None;
    }

    pub fn refresh(&mut self, items: &[TimelineItem], own_id: Option<&str>) {
        if let Some((user, _)) = &self.cached
            && user.as_deref() == own_id
        {
            return;
        }
        self.cached = Some((own_id.map(str::to_owned), read_up_to(items, own_id)));
    }

    pub fn index(&self) -> Option<usize> {
        self.cached.as_ref().and_then(|(_, ix)| *ix)
    }
}

/// The newest item that somebody other than `own_id` has read up to.
pub fn read_up_to(items: &[TimelineItem], own_id: Option<&str>) -> Option<usize> {
    items.iter().rposition(|item| match &item.kind {
        ItemKind::Event(event) => event
            .read_receipts
            .iter()
            .any(|user| Some(user.id.as_str()) != own_id),
        _ => false,
    })
}

/// The ticks of the message at `ix`. Those of others have none, and one that
/// failed says so below.
pub fn delivery(event: &EventItem, ix: usize, read_up_to: Option<usize>) -> Option<Delivery> {
    if !event.is_own {
        return None;
    }
    match event.send_state {
        SendState::Sending | SendState::Waiting => Some(Delivery::Sending),
        SendState::Failed { .. } => None,
        SendState::Sent if read_up_to.is_some_and(|read| read >= ix) => Some(Delivery::Read),
        SendState::Sent => Some(Delivery::Sent),
    }
}

/// Where the action bar of the message under the pointer goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BarPlace {
    /// Beside the bubble, on the side that stays free, with or without the
    /// quick reactions.
    Beside { reactions: bool },
    /// Over the upper edge, as in the other layouts.
    Above,
}

/// Five buttons and what is around them.
const BAR: f32 = 166.;
/// The same with three emoji and the line after them.
const BAR_WITH_REACTIONS: f32 = 266.;

/// `free` is what the widest bubble leaves of its row, so that the bar does not
/// jump from message to message.
pub fn bar_place(free: f32) -> BarPlace {
    if free >= BAR_WITH_REACTIONS {
        BarPlace::Beside { reactions: true }
    } else if free >= BAR {
        BarPlace::Beside { reactions: false }
    } else {
        BarPlace::Above
    }
}

/// The least contrast of the text in a bubble.
const READABLE: f32 = 4.5;

/// The fill of a bubble: the others' grey, ours in the hue of the accent
/// colour. The accent itself is made to stand out, not to be written on: some
/// are nearly white. So only its hue counts, as deep (or in a light theme as
/// pale) as the text needs it.
pub fn fill(theme: &Theme, own: bool) -> Hsla {
    if !own {
        let ink = if theme.dark { 0.12 } else { 0.07 };
        return theme.background.blend(theme.foreground.opacity(ink));
    }
    let (most, lightness, step) = if theme.dark {
        (0.46, 0.35, -0.01)
    } else {
        (0.75, 0.87, 0.01)
    };
    let mut fill = Hsla {
        s: theme.primary.s.min(most),
        l: lightness,
        a: 1.,
        ..theme.primary
    };
    while contrast_ratio(theme.foreground, fill) < READABLE && (0.05..0.98).contains(&fill.l) {
        fill.l += step;
    }
    fill
}

/// `color`, made lighter on a dark ground and darker on a light one until it is
/// readable there. Its hue stays.
pub fn legible(color: Hsla, ground: Hsla, dark: bool) -> Hsla {
    crate::profile_model::readable_on(color, &[ground], dark)
}

/// `theme` for what is in a bubble. On our own, what is tinted with the accent
/// colour elsewhere would vanish.
pub fn inside(theme: &Theme, own: bool) -> Theme {
    let link = legible(theme.link, fill(theme, own), theme.dark);
    if !own {
        return Theme {
            link,
            ..theme.clone()
        };
    }
    Theme {
        link,
        muted_foreground: theme.foreground.opacity(0.65),
        primary_container: theme.foreground.opacity(0.12),
        primary_on_container: theme.foreground,
        ..theme.clone()
    }
}

#[cfg(test)]
mod tests {
    use diddy_core::{Caption, MediaContent, MediaSourceRef, UserRef};

    use super::*;
    use crate::message_model::tests::event as message;
    use crate::theme_data::THEMES;
    use crate::timeline_model::columns;

    fn event(own: bool) -> EventItem {
        let ItemKind::Event(event) = message("$a", own, false).kind else {
            unreachable!()
        };
        event
    }

    fn picture(kind: MediaKind) -> MediaContent {
        MediaContent {
            kind,
            filename: "a.png".into(),
            caption: None,
            mimetype: None,
            size: None,
            width: None,
            height: None,
            blurhash: None,
            duration_ms: None,
            source: MediaSourceRef::Plain("mxc://a/b".into()),
            preview: None,
            animated: false,
            upload: None,
            spoiler: None,
            voice: None,
        }
    }

    #[test]
    fn only_the_others_in_a_group_are_introduced() {
        let first = shape(false, true, false);
        assert!(first.column && first.introduces && first.points && !first.own);
        // The next one keeps clear of the column, without a second picture.
        let next = shape(false, false, false);
        assert!(next.column && !next.introduces && !next.points);
        for group_start in [true, false] {
            for (own, direct) in [(true, false), (true, true), (false, true)] {
                let shape = shape(own, group_start, direct);
                assert!(!shape.column && !shape.introduces);
                assert_eq!(shape.points, group_start);
                assert_eq!(shape.own, own);
            }
        }
    }

    #[test]
    fn a_bubble_leaves_the_other_side_free() {
        for (timeline, phone) in [(320., true), (393., true), (460., false), (2000., false)] {
            let columns = columns(1., phone);
            for shape in [shape(true, true, false), shape(false, true, false)] {
                let most = widest_bubble(timeline, shape, columns, phone);
                let column = if shape.column {
                    avatar_column(columns)
                } else {
                    0.
                };
                let free = row_room(timeline, phone) - column - most;
                assert!(free >= 40., "{timeline}: {free}");
                assert!(most >= 200., "{timeline}: {most}");
            }
        }
        // A large window does not pull the two sides apart.
        let columns = columns(1., false);
        let own = shape(true, true, false);
        assert_eq!(
            widest_bubble(1200., own, columns, false),
            widest_bubble(3000., own, columns, false)
        );
        // Next to nothing is left while a window is dragged.
        assert!(widest_bubble(0., own, columns, false) >= MEDIA_MIN);
    }

    #[test]
    fn content_fits_into_its_bubble() {
        for marked in [false, true] {
            let mark = if marked { MARK_WIDTH } else { 0. };
            for (frame, around) in [
                (Frame::Text, 2. * BUBBLE_SIDE),
                (Frame::Media, 2. * MEDIA_EDGE),
                (Frame::Bare, 0.),
                (Frame::Loose, 0.),
            ] {
                let content = widest_content(300., frame, marked);
                assert_eq!(content + around + mark, 300.);
                assert!(content + around <= beside_mark(300., marked));
            }
        }
    }

    #[test]
    fn what_has_its_own_frame_gets_no_bubble() {
        let mut event = event(false);
        assert_eq!(frame(&event, false, false), Frame::Text);
        assert_eq!(frame(&event, true, false), Frame::Loose);
        assert_eq!(frame(&event, true, true), Frame::Bare, "an editor");
        assert_eq!(frame(&event, false, true), Frame::Bare);
        for (kind, expected) in [
            (MediaKind::Image, Frame::Media),
            (MediaKind::Video, Frame::Media),
            (MediaKind::Audio, Frame::Media),
            (MediaKind::File, Frame::Media),
            (MediaKind::Sticker, Frame::Loose),
        ] {
            event.content = EventContent::Media(Box::new(picture(kind)));
            assert_eq!(frame(&event, false, false), expected, "{kind:?}");
        }
        let mut captioned = picture(MediaKind::Image);
        captioned.caption = Some(Caption {
            body: "Look".into(),
            formatted_html: None,
        });
        event.content = EventContent::Media(Box::new(captioned));
        assert_eq!(frame(&event, false, false), Frame::Media);
    }

    #[test]
    fn the_time_finds_a_place_where_it_covers_nothing() {
        use StampPlace::*;
        assert_eq!(stamp_place(Frame::Text, true, None), InText);
        // A list, a code block or link cards at the end.
        assert_eq!(stamp_place(Frame::Text, false, None), After);
        assert_eq!(stamp_place(Frame::Media, false, Some(300.)), OnPicture);
        assert_eq!(stamp_place(Frame::Media, false, Some(60.)), After);
        // A caption, and a video or a file without one.
        assert_eq!(stamp_place(Frame::Media, true, None), InText);
        assert_eq!(stamp_place(Frame::Media, false, None), After);
        assert_eq!(stamp_place(Frame::Bare, true, Some(300.)), After);
        // An emoji or a sticker has no corner of its own to put it in.
        assert_eq!(stamp_place(Frame::Loose, true, None), Beside);
    }

    #[test]
    fn an_emoji_alone_is_large_and_three_fit_beside_the_time() {
        assert!(emoji_size(1) > emoji_size(2) && emoji_size(2) > emoji_size(3));
        assert!(
            emoji_size(3) > 32.,
            "as large as in the other layouts at least"
        );
        // In the smallest window, with an emoji about a quarter wider than its size.
        let columns = columns(1., true);
        let window = crate::window_bounds::min_size().width.into();
        let most = widest_bubble(window, shape(false, true, false), columns, true);
        for count in 1..=3 {
            let emoji = emoji_size(count) * 1.25 * count as f32;
            assert!(emoji + 70. <= most, "{count}: {emoji} of {most}");
        }
    }

    #[test]
    fn read_position_reuses_even_a_missing_receipt_until_invalidated() {
        let mut position = ReadPosition::default();
        let mut items = [message("$a", true, false)];
        position.refresh(&items, None);
        assert_eq!(position.index(), None);

        let ItemKind::Event(event) = &mut items[0].kind else {
            unreachable!()
        };
        event.read_receipts.push(UserRef {
            id: "@me:x".into(),
            name: "Me".into(),
            avatar_url: None,
        });
        // A second frame uses the cached result until the view signals the edit.
        position.refresh(&items, None);
        assert_eq!(position.index(), None);
        position.invalidate();
        position.refresh(&items, None);
        assert_eq!(position.index(), Some(0));
        position.refresh(&items, Some("@me:x"));
        assert_eq!(position.index(), None);
    }

    #[test]
    fn ticks_tell_how_far_our_message_came() {
        let reader = |id: &str| UserRef {
            id: id.into(),
            name: id.into(),
            avatar_url: None,
        };
        let mut items: Vec<TimelineItem> = ["$a", "$b", "$c"]
            .iter()
            .map(|id| message(id, true, false))
            .collect();
        assert_eq!(read_up_to(&items, Some("@me:x")), None);
        if let ItemKind::Event(event) = &mut items[2].kind {
            event.read_receipts = vec![reader("@me:x")];
        }
        assert_eq!(read_up_to(&items, Some("@me:x")), None, "our own receipt");
        if let ItemKind::Event(event) = &mut items[1].kind {
            event.read_receipts = vec![reader("@me:x"), reader("@ava:x")];
        }
        let read = read_up_to(&items, Some("@me:x"));
        assert_eq!(read, Some(1));

        let mut own = event(true);
        // Who read a message has read those before it.
        assert_eq!(delivery(&own, 0, read), Some(Delivery::Read));
        assert_eq!(delivery(&own, 1, read), Some(Delivery::Read));
        assert_eq!(delivery(&own, 2, read), Some(Delivery::Sent));
        assert_eq!(delivery(&own, 0, None), Some(Delivery::Sent));
        for state in [SendState::Sending, SendState::Waiting] {
            own.send_state = state;
            assert_eq!(delivery(&own, 0, read), Some(Delivery::Sending));
        }
        own.send_state = SendState::Failed {
            error: "offline".into(),
            verify: false,
        };
        assert_eq!(delivery(&own, 0, read), None);
        assert_eq!(delivery(&event(false), 0, read), None);
    }

    #[test]
    fn the_bar_goes_beside_the_bubble_when_there_is_room() {
        assert_eq!(bar_place(90.), BarPlace::Above);
        assert_eq!(bar_place(200.), BarPlace::Beside { reactions: false });
        assert_eq!(bar_place(400.), BarPlace::Beside { reactions: true });
    }

    #[test]
    fn text_is_readable_in_every_bubble() {
        for def in &THEMES {
            for theme in [
                Theme::from_def(def, None),
                Theme::from_def(def, None).into_monochrome(),
                crate::phone_theme::on_phone(Theme::from_def(def, None)),
            ] {
                let name = def.id;
                let (own, other) = (fill(&theme, true), fill(&theme, false));
                for bubble in [own, other] {
                    assert!(
                        contrast_ratio(theme.foreground, bubble) >= READABLE,
                        "{name}: text"
                    );
                    assert!(
                        contrast_ratio(theme.background, bubble) >= 1.08,
                        "{name}: the bubble does not show"
                    );
                }
                for (own, bubble) in [(true, own), (false, other)] {
                    let link = inside(&theme, own).link;
                    assert!(contrast_ratio(link, bubble) >= READABLE, "{name}: link");
                }
                if !theme.monochrome {
                    assert_ne!(own, other, "{name}");
                }
            }
        }
    }

    #[test]
    fn an_accent_of_the_user_stays_readable() {
        for accent in [0xffffff, 0xffe500, 0xff4fa3, 0x000000, 0x00ff66] {
            let accent: Hsla = gpui::rgb(accent).into();
            for theme in [Theme::dark(Some(accent)), Theme::light(Some(accent))] {
                let own = fill(&theme, true);
                assert!(contrast_ratio(theme.foreground, own) >= READABLE);
            }
        }
    }
}
