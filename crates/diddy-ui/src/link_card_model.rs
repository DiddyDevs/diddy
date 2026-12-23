//! Rules for link cards under messages: which links get one, how big the
//! picture is, how the accent colour is read.

use crate::membership_model::compact_count;
use crate::timeline_model::time_in;
use chrono::Datelike;
use diddy_core::link_preview::extract_urls;
use diddy_core::{
    EventContent, MediaContent, MediaKind, MediaSourceRef, PreviewImage, XPostContent, XPostMedia,
    strip_reply_fallback,
};

pub const CARD_WIDTH: f32 = 400.;
/// The picture of a card is never taller than this.
pub const PICTURE_MAX_HEIGHT: f32 = 225.;
/// Pictures inside a post on X.
pub const POST_PICTURE_MAX_HEIGHT: f32 = 300.;
/// Width taken by the accent stripe, border and padding around the picture:
/// 4 + 1 px of border and 12 px of margin on both sides.
pub const PICTURE_INSET: f32 = 4. + 1. + 24.;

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
    media: &XPostMedia,
) -> (Option<PreviewImage>, String, Option<MediaContent>) {
    match media {
        XPostMedia::Photo { url, .. } => (Some(PreviewImage::Http(url.clone())), url.clone(), None),
        XPostMedia::Video { url, poster } => (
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

/// "3:48 PM · Dec 14, 2026" for a post's Unix time, in the zone `tz`.
pub fn post_date_label<Tz: chrono::TimeZone>(tz: &Tz, seconds: i64) -> Option<String>
where
    Tz::Offset: std::fmt::Display,
{
    let ms = u64::try_from(seconds).ok()?.checked_mul(1000)?;
    let time = time_in(ms, tz)?;
    let date = diddy_core::dates::month_first_date(time.year(), time.month(), time.day());
    Some(format!("{} · {date}", time.format("%-I:%M %p")))
}

/// The counts under a post ("1.3K replies", "1 repost"), in the order of X's
/// own action bar; counts the API did not send are left out.
pub fn post_stats(post: &XPostContent) -> Vec<String> {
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

/// `#rgb`, `#rrggbb` or `#rrggbbaa` as `0xRRGGBB` (the alpha is dropped).
pub fn parse_hex_color(text: &str) -> Option<u32> {
    let hex = text.trim().strip_prefix('#')?;
    if !hex.is_ascii() {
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
mod tests {
    use super::*;

    fn post_with(
        replies: Option<u64>,
        reposts: Option<u64>,
        likes: Option<u64>,
        views: Option<u64>,
    ) -> XPostContent {
        XPostContent {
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
            post_date_label(&chrono::Utc, 1_797_270_519).as_deref(),
            Some("5:48 PM · Dec 14, 2026")
        );
        let plus_two = chrono::FixedOffset::east_opt(2 * 3600).unwrap();
        assert_eq!(
            post_date_label(&plus_two, 1_797_270_519).as_deref(),
            Some("7:48 PM · Dec 14, 2026")
        );
        assert_eq!(post_date_label(&chrono::Utc, i64::MAX), None);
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
    fn post_videos_keep_the_poster_separate_from_playback() {
        let url = "https://video.twimg.com/a.mp4".to_owned();
        let poster = "https://pbs.twimg.com/a.jpg".to_owned();
        let (shown, target, video) = post_media_sources(&XPostMedia::Video {
            url: url.clone(),
            poster: Some(poster.clone()),
        });
        assert_eq!(shown, Some(PreviewImage::Http(poster.clone())));
        assert_eq!(target, url);
        assert_eq!(
            video.expect("playable video").source,
            MediaSourceRef::XVideo(url)
        );
        let (_, _, photo) = post_media_sources(&XPostMedia::Photo {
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
        assert_eq!(parse_hex_color("#gggggg"), None);
    }
}
