//! Rules for link cards under messages: which links get one, how big the
//! picture is, how the accent colour is read, and how the list that several
//! links make is folded.

use std::collections::HashSet;

use crate::membership_model::compact_count;
use crate::timeline_model::{parts, time_in};
use diddy_core::link_preview::extract_urls;
use diddy_core::{
    EventContent, LinkCard, MediaContent, MediaKind, MediaSourceRef, PreviewImage,
    SocialPostContent, SocialPostMedia, link_preview, strip_reply_fallback,
};
use jiff::tz::TimeZone;

pub const CARD_WIDTH: f32 = 400.;
/// The picture of a card is never taller than this.
pub const PICTURE_MAX_HEIGHT: f32 = 225.;
/// Pictures inside a post on X.
pub const POST_PICTURE_MAX_HEIGHT: f32 = 300.;
/// Width taken by the accent stripe, border and padding around the picture:
/// 4 + 1 px of border and 12 px of margin on both sides.
pub const PICTURE_INSET: f32 = 4. + 1. + 24.;

/// The rows a folded list of links shows.
pub const FOLDED_ROWS: usize = 3;

/// What the user opened in the lists of links: rows that show their whole
/// preview, and lists that show every row. Links are told apart by their URL,
/// so rows that arrive, leave or move keep what was done to the others.
#[derive(Default, Clone, Debug)]
pub struct LinkFolds {
    open: HashSet<(String, String)>,
    unfolded: HashSet<String>,
}

impl LinkFolds {
    /// Whether a list of `count` links has rows to fold away: not for a single
    /// one, which would take as much room as the button that hides it.
    pub fn folds(count: usize) -> bool {
        count > FOLDED_ROWS + 1
    }

    pub fn is_open(&self, message: &str, url: &str) -> bool {
        self.open.contains(&(message.to_owned(), url.to_owned()))
    }

    pub fn is_unfolded(&self, message: &str) -> bool {
        self.unfolded.contains(message)
    }

    /// Whether row `ix` of the `count` links of `message` is shown. An open
    /// row always is: an edit that adds links above it must not hide it.
    pub fn shows(&self, message: &str, url: &str, ix: usize, count: usize) -> bool {
        ix < FOLDED_ROWS
            || !Self::folds(count)
            || self.is_unfolded(message)
            || self.is_open(message, url)
    }

    /// Opens or closes a row. Returns whether it closed.
    pub fn toggle_row(&mut self, message: &str, url: &str) -> bool {
        let key = (message.to_owned(), url.to_owned());
        let closed = self.open.remove(&key);
        if !closed {
            self.open.insert(key);
        }
        closed
    }

    /// Unfolds the list of `message`, or folds it, which also closes the rows
    /// it hides. `urls` are its links, in order. Returns the closed ones.
    pub fn toggle_list(&mut self, message: &str, urls: &[&str]) -> Vec<String> {
        if !self.unfolded.remove(message) {
            self.unfolded.insert(message.to_owned());
            return Vec::new();
        }
        urls.iter()
            .skip(FOLDED_ROWS)
            .filter(|url| self.open.remove(&(message.to_owned(), (**url).to_owned())))
            .map(|url| (*url).to_owned())
            .collect()
    }
}

/// The two lines of a link in a list: where it leads and what is there. Until
/// its card has arrived, the link itself says both.
pub fn row_texts(card: Option<&LinkCard>, url: &str) -> (String, String) {
    match card {
        None => (link_preview::display_host(url), url.to_owned()),
        Some(LinkCard::Page(page)) => (
            page.site_name
                .clone()
                .unwrap_or_else(|| link_preview::display_host(url)),
            one_line(page.title.as_deref().unwrap_or(url)),
        ),
        Some(LinkCard::Picture(_)) => (link_preview::display_host(url), url.to_owned()),
        Some(LinkCard::SocialPost(x)) => {
            let text = one_line(&x.post.text);
            (
                if x.post.author == x.post.platform && x.post.handle.is_empty() {
                    x.post.author.clone()
                } else if x.post.handle.is_empty() {
                    format!("{} · {}", x.post.platform, x.post.author)
                } else {
                    format!("{} · {}", x.post.platform, x.post.byline())
                },
                if text.is_empty() {
                    x.post.author.clone()
                } else {
                    text
                },
            )
        }
    }
}

/// Line breaks and runs of spaces become one space.
fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The small picture of a link in a list, and whether it stands for a video.
pub fn row_picture(card: &LinkCard) -> (Option<PreviewImage>, bool) {
    match card {
        LinkCard::Page(page) => (page.image.clone(), page.video),
        LinkCard::Picture(picture) => (Some(picture.clone()), false),
        LinkCard::SocialPost(x) => {
            let first = x.post.media.first().map(post_media_sources);
            let video = matches!(
                x.post.media.first(),
                Some(SocialPostMedia::Thumbnail { .. })
            ) || first.as_ref().is_some_and(|(_, _, video)| video.is_some());
            let picture = first.and_then(|(shown, ..)| shown).or_else(|| {
                x.post
                    .avatar
                    .as_ref()
                    .map(|url| PreviewImage::Http(url.clone()))
            });
            (picture, video)
        }
    }
}

/// Whether opening a row shows more than the row already does.
pub fn row_opens(card: &LinkCard) -> bool {
    match card {
        LinkCard::Page(page) => page.description.is_some() || page.image.is_some(),
        LinkCard::Picture(_) | LinkCard::SocialPost(_) => true,
    }
}

/// The videos a card can play, which have to stop when it is closed.
pub fn card_videos(card: &LinkCard) -> Vec<MediaSourceRef> {
    let LinkCard::SocialPost(x) = card else {
        return Vec::new();
    };
    std::iter::once(&x.post)
        .chain(x.quote.as_ref())
        .flat_map(|post| &post.media)
        .filter_map(|media| post_media_sources(media).2)
        .map(|video| video.source)
        .collect()
}

/// The links of a message that get a card. Only text, notices and emotes
/// have them; a reply's quoted text does not count.
pub fn card_urls(content: &EventContent) -> Vec<String> {
    match content {
        EventContent::Message { body, .. } if body.contains("http") => {
            extract_urls(strip_reply_fallback(body))
        }
        _ => Vec::new(),
    }
}

/// Only the picture or poster is fetched on display. The player gets
/// the video source on Play and the browser link remains a fallback.
pub fn post_media_sources(
    media: &SocialPostMedia,
) -> (Option<PreviewImage>, String, Option<MediaContent>) {
    match media {
        SocialPostMedia::Thumbnail { url, link } => {
            (Some(PreviewImage::Http(url.clone())), link.clone(), None)
        }
        SocialPostMedia::Photo { url, .. } => {
            (Some(PreviewImage::Http(url.clone())), url.clone(), None)
        }
        SocialPostMedia::Video { url, poster } => (
            poster.clone().map(PreviewImage::Http),
            url.clone(),
            Some(MediaContent {
                kind: MediaKind::Video,
                source: MediaSourceRef::XVideo(url.clone()),
                filename: "post.mp4".into(),
                mimetype: Some("video/mp4".into()),
                caption: None,
                size: None,
                width: None,
                height: None,
                blurhash: None,
                duration_ms: None,
                preview: None,
                animated: false,
                upload: None,
                spoiler: None,
                voice: None,
            }),
        ),
    }
}

/// "3:48 PM · Dec 14, 2026" for a post's Unix time, in the zone `tz`; "15:48" with `hour24`.
pub fn post_date_label(tz: &TimeZone, seconds: i64, hour24: bool) -> Option<String> {
    let ms = u64::try_from(seconds).ok()?.checked_mul(1000)?;
    let time = time_in(ms, tz)?;
    let (year, month, day) = parts(time.date());
    let date = diddy_core::dates::month_first_date(year, month, day);
    let clock = if hour24 { "%H:%M" } else { "%-I:%M %p" };
    Some(format!("{} · {date}", time.strftime(clock)))
}

/// The counts under a post ("1.3K replies", "1 repost"), in the order of X's
/// own action bar; counts the API did not send are left out.
pub fn post_stats(post: &SocialPostContent) -> Vec<String> {
    // The number shown is rounded; the plural form goes by the exact one.
    [
        post.replies.map(|n| {
            diddy_i18n::tn!(
                "{{number}} reply",
                "{{number}} replies",
                n,
                number = compact_count(n)
            )
        }),
        post.reposts.map(|n| {
            diddy_i18n::tn!(
                "{{number}} repost",
                "{{number}} reposts",
                n,
                number = compact_count(n)
            )
        }),
        post.likes.map(|n| {
            diddy_i18n::tn!(
                "{{number}} like",
                "{{number}} likes",
                n,
                number = compact_count(n)
            )
        }),
        post.views.map(|n| {
            diddy_i18n::tn!(
                "{{number}} view",
                "{{number}} views",
                n,
                number = compact_count(n)
            )
        }),
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// Size of a picture that fills `width` px of a card: as wide as the card
/// allows, as tall as its shape needs, but not taller than `max_height`.
pub fn picture_box(natural: (u32, u32), width: f32, max_height: f32) -> (f32, f32) {
    if natural.0 == 0 || natural.1 == 0 || width <= 0. {
        return (width.max(0.), 0.);
    }
    let height = width * natural.1 as f32 / natural.0 as f32;
    (width, height.min(max_height).round().max(1.))
}

/// The box of a picture that a link leads to: all of it, and no larger than it
/// is.
pub fn whole_picture_box(natural: (u32, u32), width: f32, max_height: f32) -> (f32, f32) {
    let (w, h) = (natural.0.max(1) as f32, natural.1.max(1) as f32);
    let scale = (width.max(0.) / w).min(max_height / h).min(1.);
    ((w * scale).round().max(1.), (h * scale).round().max(1.))
}

/// `#rgb`, `#rrggbb` or `#rrggbbaa` as `0xRRGGBB` (the alpha is dropped).
pub fn parse_hex_color(text: &str) -> Option<u32> {
    let hex = text.trim().strip_prefix('#')?;
    if !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let digit = |s: &str| u32::from_str_radix(s, 16).ok();
    match hex.len() {
        3 => {
            let [r, g, b] = [&hex[0..1], &hex[1..2], &hex[2..3]].map(|d| digit(d).map(|v| v * 17));
            Some(r? << 16 | g? << 8 | b?)
        }
        6 | 8 => digit(&hex[..6]),
        _ => None,
    }
}

#[cfg(test)]
mod spec;

#[cfg(test)]
mod tests {
    use super::*;
    use diddy_core::{LinkPreview, SocialPost};

    fn post_with(
        replies: Option<u64>,
        reposts: Option<u64>,
        likes: Option<u64>,
        views: Option<u64>,
    ) -> SocialPostContent {
        SocialPostContent {
            platform: "X",
            link: "https://x.com/i/status/1".into(),
            id: "1".into(),
            author: "A".into(),
            handle: "a".into(),
            text: "t".into(),
            media: Vec::new(),
            avatar: None,
            verified: false,
            created: None,
            replies,
            reposts,
            likes,
            views,
        }
    }

    #[test]
    fn post_counts_are_compact_and_skip_missing_ones() {
        let post = post_with(Some(1307), Some(1), None, Some(399_953));
        assert_eq!(
            post_stats(&post),
            ["1.3K replies", "1 repost", "400K views"]
        );
        assert!(post_stats(&post_with(None, None, None, None)).is_empty());
        assert_eq!(
            post_stats(&post_with(Some(0), None, None, None)),
            ["0 replies"]
        );
    }

    #[test]
    fn post_time_is_written_like_on_x() {
        assert_eq!(
            post_date_label(&TimeZone::UTC, 1_797_270_519, false).as_deref(),
            Some("5:48 PM · Dec 14, 2026")
        );
        let plus_two = TimeZone::fixed(jiff::tz::Offset::constant(2));
        assert_eq!(
            post_date_label(&plus_two, 1_797_270_519, false).as_deref(),
            Some("7:48 PM · Dec 14, 2026")
        );
        assert!(
            post_date_label(&TimeZone::UTC, 1_797_270_519, true)
                .is_some_and(|label| !label.contains("AM") && !label.contains("PM"))
        );
        assert_eq!(post_date_label(&TimeZone::UTC, i64::MAX, false), None);
    }

    fn text(body: &str) -> EventContent {
        EventContent::Message {
            style: diddy_core::MessageStyle::Text,
            body: body.into(),
            formatted_html: None,
            edited: false,
        }
    }

    #[test]
    fn thumbnails_open_the_video_without_loading_a_player() {
        let media = SocialPostMedia::Thumbnail {
            url: "https://i.ytimg.com/vi/abcdefghijk/0.jpg".into(),
            link: "https://www.youtube.com/watch?v=abcdefghijk".into(),
        };
        let (image, target, player) = post_media_sources(&media);
        assert!(image.is_some());
        assert_eq!(target, "https://www.youtube.com/watch?v=abcdefghijk");
        assert!(player.is_none());
    }

    #[test]
    fn post_videos_keep_the_poster_separate_from_playback() {
        let url = "https://video.twimg.com/a.mp4".to_owned();
        let poster = "https://pbs.twimg.com/a.jpg".to_owned();
        let (shown, target, video) = post_media_sources(&SocialPostMedia::Video {
            url: url.clone(),
            poster: Some(poster.clone()),
        });
        assert_eq!(shown, Some(PreviewImage::Http(poster.clone())));
        assert_eq!(target, url);
        assert_eq!(
            video.expect("playable video").source,
            MediaSourceRef::XVideo(url)
        );
        let (_, _, photo) = post_media_sources(&SocialPostMedia::Photo {
            url: poster,
            alt: String::new(),
        });
        assert!(photo.is_none());
    }

    #[test]
    fn only_messages_with_links_get_cards() {
        assert_eq!(
            card_urls(&text("look https://example.com/a")),
            ["https://example.com/a"]
        );
        assert!(card_urls(&text("nothing here")).is_empty());
        assert!(card_urls(&EventContent::Redacted { reason: None }).is_empty());
    }

    #[test]
    fn a_reply_does_not_repeat_the_links_it_quotes() {
        let body = "> <@a:b.c> https://quoted.example/x\n\nand my answer https://mine.example/y";
        assert_eq!(card_urls(&text(body)), ["https://mine.example/y"]);
    }

    #[test]
    fn pictures_keep_their_shape_up_to_the_limit() {
        assert_eq!(picture_box((800, 400), 371., 225.), (371., 186.));
        assert_eq!(picture_box((400, 800), 371., 225.), (371., 225.));
        assert_eq!(picture_box((0, 0), 371., 225.), (371., 0.));
    }

    #[test]
    fn hex_colours() {
        assert_eq!(parse_hex_color("#ff6fa5"), Some(0xff6fa5));
        assert_eq!(parse_hex_color("#f0a"), Some(0xff00aa));
        assert_eq!(parse_hex_color("#11223344"), Some(0x112233));
        assert_eq!(parse_hex_color("#12345"), None);
        assert_eq!(parse_hex_color("red"), None);
        assert_eq!(parse_hex_color("#112233zz"), None);
        assert_eq!(parse_hex_color("#+12345"), None);
        assert_eq!(parse_hex_color("#gggggg"), None);
    }

    fn page(title: Option<&str>, description: Option<&str>) -> LinkCard {
        LinkCard::Page(LinkPreview {
            title: title.map(str::to_owned),
            description: description.map(str::to_owned),
            site_name: None,
            image: None,
            color: None,
            video: false,
        })
    }

    #[test]
    fn a_row_says_where_it_leads_and_what_is_there() {
        let url = "https://www.example.org/a";
        assert_eq!(
            row_texts(None, url),
            ("example.org".to_owned(), url.to_owned())
        );
        assert_eq!(
            row_texts(Some(&page(Some("Two\n  lines"), None)), url),
            ("example.org".to_owned(), "Two lines".to_owned())
        );
        let mut post = post_with(None, None, None, None);
        post.text = "first\n\nsecond".into();
        let card = |post| LinkCard::SocialPost(Box::new(SocialPost { post, quote: None }));
        assert_eq!(
            row_texts(Some(&card(post.clone())), url),
            ("X · @a".to_owned(), "first second".to_owned())
        );
        post.text.clear();
        assert_eq!(row_texts(Some(&card(post)), url).1, "A");
        let picture = LinkCard::Picture(PreviewImage::Http(url.into()));
        assert_eq!(row_texts(Some(&picture), url), row_texts(None, url));
    }

    #[test]
    fn a_linked_picture_is_shown_whole_and_not_enlarged() {
        assert_eq!(whole_picture_box((800, 400), 400., 300.), (400., 200.));
        assert_eq!(whole_picture_box((300, 900), 400., 300.), (100., 300.));
        assert_eq!(whole_picture_box((32, 16), 400., 300.), (32., 16.));
        assert_eq!(whole_picture_box((4000, 1), 400., 300.), (400., 1.));
        assert_eq!(whole_picture_box((0, 0), 400., 300.), (1., 1.));
    }

    #[test]
    fn a_row_opens_only_if_there_is_more_to_see() {
        assert!(!row_opens(&page(Some("t"), None)));
        assert!(row_opens(&page(Some("t"), Some("d"))));
    }

    #[test]
    fn the_videos_of_a_post_and_its_quote_stop_with_the_row() {
        let video = |url: &str| SocialPostMedia::Video {
            url: url.into(),
            poster: None,
        };
        let mut post = post_with(None, None, None, None);
        post.avatar = Some("https://pbs.twimg.com/avatar.jpg".into());
        post.media = vec![video("https://video.twimg.com/a.mp4")];
        let mut quote = post_with(None, None, None, None);
        quote.media = vec![video("https://video.twimg.com/b.mp4")];
        let card = LinkCard::SocialPost(Box::new(SocialPost {
            post,
            quote: Some(quote),
        }));
        assert_eq!(card_videos(&card).len(), 2);
        // No poster: the author stands in, marked as a video.
        let (picture, is_video) = row_picture(&card);
        assert!(picture.is_some() && is_video);
        assert!(card_videos(&page(None, None)).is_empty());
    }

    #[test]
    fn only_long_lists_fold() {
        assert!(!LinkFolds::folds(4));
        assert!(LinkFolds::folds(5));
    }
}
