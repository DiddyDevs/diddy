//! SponsorBlock (<https://sponsor.ajay.app>, community data, CC BY-NC-SA 4.0).
//! Privacy: we ask for the first 4 hex characters of sha256(video id) only and pick our video
//! from the answer, so the server does not learn which video is watched.

use std::collections::HashSet;
use std::time::Duration;

use reqwest::Url;
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::youtube::{MAX_START, is_video_id};

pub const SPONSORBLOCK_API: &str = "https://sponsor.ajay.app";
const TIMEOUT: Duration = Duration::from_secs(6);
/// The answer to a hash prefix lists many videos; more than this is not ours to read.
const MAX_BODY: usize = 8 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SponsorCategory {
    Sponsor,
    Selfpromo,
    Interaction,
    Intro,
    Outro,
    Preview,
    MusicOfftopic,
    Filler,
}

impl SponsorCategory {
    pub const ALL: [Self; 8] = [
        Self::Sponsor,
        Self::Selfpromo,
        Self::Interaction,
        Self::Intro,
        Self::Outro,
        Self::Preview,
        Self::MusicOfftopic,
        Self::Filler,
    ];

    /// What the old client skips by default.
    pub const DEFAULT: [Self; 3] = [Self::Sponsor, Self::Selfpromo, Self::Interaction];

    /// The name the API uses.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Sponsor => "sponsor",
            Self::Selfpromo => "selfpromo",
            Self::Interaction => "interaction",
            Self::Intro => "intro",
            Self::Outro => "outro",
            Self::Preview => "preview",
            Self::MusicOfftopic => "music_offtopic",
            Self::Filler => "filler",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|c| c.as_str() == name)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Sponsor => "Sponsor",
            Self::Selfpromo => "Self promotion",
            Self::Interaction => "Interaction reminder (subscribe, like)",
            Self::Intro => "Intro animation",
            Self::Outro => "Endcards and credits",
            Self::Preview => "Preview and recap",
            Self::MusicOfftopic => "Non-music part in music videos",
            Self::Filler => "Filler tangent",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct SkipSegment {
    pub start: f64,
    pub end: f64,
    pub category: SponsorCategory,
    pub uuid: String,
}

/// First 4 hex characters of sha256(video id).
pub fn hash_prefix(video_id: &str) -> String {
    let hash = Sha256::digest(video_id.as_bytes());
    hex::encode(&hash[..2])
}

/// The request for one video's segments, or `None` for something that is no video id or when
/// there is nothing to ask for.
pub fn request_url(video_id: &str, categories: &[SponsorCategory]) -> Option<Url> {
    if !is_video_id(video_id) || categories.is_empty() {
        return None;
    }
    let names: Vec<&str> = categories.iter().map(|c| c.as_str()).collect();
    let mut url = Url::parse(SPONSORBLOCK_API).ok()?;
    url.set_path(&format!("/api/skipSegments/{}", hash_prefix(video_id)));
    url.query_pairs_mut()
        .append_pair("categories", &serde_json::to_string(&names).ok()?)
        .append_pair("actionTypes", r#"["skip"]"#);
    Some(url)
}

/// Picks the skippable segments of one video out of a hash-prefix answer.
pub fn select_segments(
    body: &Value,
    video_id: &str,
    categories: &[SponsorCategory],
) -> Vec<SkipSegment> {
    let Some(entry) = body
        .as_array()
        .and_then(|items| items.iter().find(|i| i["videoID"] == video_id))
    else {
        return Vec::new();
    };
    let Some(raw_segments) = entry["segments"].as_array() else {
        return Vec::new();
    };
    let mut segments: Vec<SkipSegment> = raw_segments
        .iter()
        .take(200)
        .filter_map(|raw| {
            let category = SponsorCategory::parse(raw["category"].as_str()?)?;
            if !categories.contains(&category) {
                return None;
            }
            if raw.get("actionType").is_some_and(|a| a != "skip") {
                return None;
            }
            let [start, end] = raw["segment"].as_array()?.as_slice() else {
                return None;
            };
            let (start, end) = (start.as_f64()?, end.as_f64()?);
            if !start.is_finite()
                || !end.is_finite()
                || start < 0.0
                || end > MAX_START
                || end - start < 1.0
            {
                return None;
            }
            let uuid = raw["UUID"].as_str().map_or_else(
                || format!("{start}-{end}"),
                |u| u.chars().take(128).collect(),
            );
            Some(SkipSegment {
                start,
                end,
                category,
                uuid,
            })
        })
        .collect();
    segments.sort_by(|a, b| a.start.total_cmp(&b.start));
    segments
}

/// Stop skipping this close to the end of a segment (already past it, practically).
const END_MARGIN: f64 = 0.5;

/// The segment to skip at `position`, unless it was skipped already. `skipped` remembers
/// skipped segments; a segment counts again once the position is before its start (someone
/// seeked back).
pub fn segment_to_skip<'a>(
    segments: &'a [SkipSegment],
    position: f64,
    skipped: &mut HashSet<String>,
) -> Option<&'a SkipSegment> {
    for segment in segments {
        if position < segment.start - 1.0 {
            skipped.remove(&segment.uuid);
        }
    }
    segments.iter().find(|s| {
        position >= s.start && position < s.end - END_MARGIN && !skipped.contains(&s.uuid)
    })
}

/// Loads the segments to skip for a video. Any failure (offline, blocked, 404 = no segments)
/// gives an empty list: skipping is a nice extra, never a reason for an error.
pub async fn fetch_segments(video_id: &str, categories: &[SponsorCategory]) -> Vec<SkipSegment> {
    let Some(url) = request_url(video_id, categories) else {
        return Vec::new();
    };
    let body = async {
        let client = reqwest::Client::builder()
            .timeout(TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .ok()?;
        let mut response = client.get(url).send().await.ok()?;
        if !response.status().is_success() {
            return None;
        }
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await.ok()? {
            body.extend_from_slice(&chunk);
            if body.len() > MAX_BODY {
                return None;
            }
        }
        serde_json::from_slice::<Value>(&body).ok()
    }
    .await;
    body.map_or_else(Vec::new, |body| {
        select_segments(&body, video_id, categories)
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const ID: &str = "dQw4w9WgXcQ";

    #[test]
    fn the_hash_prefix_is_four_hex_characters_of_sha256() {
        // sha256("dQw4w9WgXcQ") starts with "5d62"; the old client sends the same prefix
        let prefix = hash_prefix(ID);
        assert_eq!(prefix.len(), 4);
        assert_eq!(prefix, hex::encode(&Sha256::digest(ID)[..2]));
        assert_eq!(hash_prefix("abc"), "ba78"); // sha256("abc") = ba7816bf...
    }

    #[test]
    fn the_request_names_the_prefix_and_the_categories() {
        let url = request_url(ID, &SponsorCategory::DEFAULT).unwrap();
        assert_eq!(url.host_str(), Some("sponsor.ajay.app"));
        assert_eq!(url.path(), format!("/api/skipSegments/{}", hash_prefix(ID)));
        assert!(!url.as_str().contains(ID));
        let query: Vec<(String, String)> = url
            .query_pairs()
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();
        assert_eq!(
            query,
            [
                (
                    "categories".into(),
                    r#"["sponsor","selfpromo","interaction"]"#.into()
                ),
                ("actionTypes".into(), r#"["skip"]"#.into()),
            ]
        );
        assert!(request_url("bad", &SponsorCategory::DEFAULT).is_none());
        assert!(request_url(ID, &[]).is_none());
    }

    #[test]
    fn categories_round_trip_their_names() {
        for category in SponsorCategory::ALL {
            assert_eq!(SponsorCategory::parse(category.as_str()), Some(category));
            assert!(!category.label().is_empty());
        }
        assert_eq!(SponsorCategory::parse("nope"), None);
        assert_eq!(SponsorCategory::MusicOfftopic.as_str(), "music_offtopic");
    }

    fn answer() -> Value {
        json!([
            {"videoID": "otherVideo1", "segments": [
                {"category":"sponsor","segment":[1,20],"UUID":"x"}]},
            {"videoID": ID, "segments": [
                {"category":"selfpromo","actionType":"skip","segment":[100.5,130],"UUID":"b"},
                {"category":"sponsor","segment":[10,40],"UUID":"a"},
                {"category":"intro","segment":[0,5],"UUID":"c"},
                {"category":"sponsor","actionType":"mute","segment":[50,60],"UUID":"d"},
                {"category":"sponsor","segment":[50,50.5],"UUID":"e"},
                {"category":"sponsor","segment":[-1,5],"UUID":"f"},
                {"category":"sponsor","segment":[10,100000],"UUID":"g"},
                {"category":"sponsor","segment":[1,2,3],"UUID":"h"},
                {"category":"sponsor","segment":["1",9],"UUID":"i"},
                {"category":"bogus","segment":[1,9],"UUID":"j"},
                {"category":"interaction","segment":[200,210]}
            ]}
        ])
    }

    #[test]
    fn only_valid_segments_of_the_wanted_categories_are_kept() {
        let segments = select_segments(&answer(), ID, &SponsorCategory::DEFAULT);
        let seen: Vec<(f64, f64, &str)> = segments
            .iter()
            .map(|s| (s.start, s.end, s.uuid.as_str()))
            .collect();
        assert_eq!(
            seen,
            [
                (10.0, 40.0, "a"),
                (100.5, 130.0, "b"),
                (200.0, 210.0, "200-210")
            ]
        );
        assert_eq!(segments[0].category, SponsorCategory::Sponsor);
        let all = select_segments(&answer(), ID, &SponsorCategory::ALL);
        assert_eq!(all.len(), 4);
        assert_eq!(all[0].category, SponsorCategory::Intro);
    }

    #[test]
    fn an_answer_without_our_video_is_empty() {
        assert!(select_segments(&answer(), "aaaaaaaaaaa", &SponsorCategory::ALL).is_empty());
        assert!(select_segments(&json!({"a": 1}), ID, &SponsorCategory::ALL).is_empty());
        assert!(select_segments(&json!([{"videoID": ID}]), ID, &SponsorCategory::ALL).is_empty());
    }

    fn segment(start: f64, end: f64, uuid: &str) -> SkipSegment {
        SkipSegment {
            start,
            end,
            category: SponsorCategory::Sponsor,
            uuid: uuid.into(),
        }
    }

    #[test]
    fn a_segment_is_skipped_once_until_someone_seeks_back() {
        let segments = [segment(10.0, 20.0, "a"), segment(50.0, 60.0, "b")];
        let mut skipped = HashSet::new();
        assert!(segment_to_skip(&segments, 5.0, &mut skipped).is_none());
        assert_eq!(
            segment_to_skip(&segments, 10.0, &mut skipped).unwrap().uuid,
            "a"
        );
        skipped.insert("a".into());
        assert!(segment_to_skip(&segments, 12.0, &mut skipped).is_none());
        // right at the end of a segment is past it
        assert!(segment_to_skip(&segments, 19.6, &mut skipped).is_none());
        assert_eq!(
            segment_to_skip(&segments, 55.0, &mut skipped).unwrap().uuid,
            "b"
        );
        // seeking back before the start (with a margin of one second) arms it again
        assert!(segment_to_skip(&segments, 9.5, &mut skipped).is_none());
        assert!(skipped.contains("a"));
        assert!(segment_to_skip(&segments, 8.0, &mut skipped).is_none());
        assert!(!skipped.contains("a"));
        assert_eq!(
            segment_to_skip(&segments, 11.0, &mut skipped).unwrap().uuid,
            "a"
        );
    }
}
