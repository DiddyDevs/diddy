//! Emoji metadata, search, shortcode helpers, and usage history.

use std::cmp::Reverse;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

use diddy_core::private_file::{self, Stored};
use emojis::{Emoji, Group, SkinTone};
use serde::{Deserialize, Serialize};

mod board;
mod picker;
mod sticker_picker;
pub use board::{BoardTab, EmojiBoard, EmojiBoardEvent};
pub use picker::{EmojiPicker, EmojiPickerEvent};
pub use sticker_picker::{StickerPicker, StickerPickerEvent, sticker_board_packs};

/// A search hit. The emoji reference is static data bundled in the `emojis` crate.
#[derive(Clone, Copy, Debug)]
pub struct EmojiMatch {
    pub emoji: &'static Emoji,
    pub shortcode: &'static str,
    pub score: u8,
}

/// Search names and aliases. Match priorities are exact shortcode, shortcode
/// prefix, name word prefix, then substring; CLDR order breaks ties.
pub fn search(query: &str, limit: usize) -> Vec<EmojiMatch> {
    search_with_skin_tone(query, limit, SkinTone::Default)
}

/// Search while selecting the requested tone for supported emoji.
pub fn search_with_skin_tone(query: &str, limit: usize, tone: SkinTone) -> Vec<EmojiMatch> {
    if limit == 0 {
        return Vec::new();
    }
    let query = query.trim().trim_matches(':').to_lowercase();
    if query.is_empty() {
        return emojis::iter()
            .take(limit)
            .filter_map(|emoji| match_for(emoji, tone, 4))
            .collect();
    }

    let mut hits = Vec::new();
    for entry in index() {
        if let Some(score) = entry.score(&query)
            && let Some(hit) = match_for(entry.emoji, tone, score)
        {
            hits.push(hit);
        }
    }
    hits.sort_by_key(|hit| hit.score);
    hits.truncate(limit);
    hits
}

/// An emoji with its shortcodes and name in lowercase. Search runs on every
/// keystroke after `:` and in the picker, so the lowercasing is done once.
struct Indexed {
    emoji: &'static Emoji,
    codes: Vec<String>,
    name: String,
}

impl Indexed {
    /// How well `query` (lowercase) matches: 0 exact shortcode, 1 shortcode
    /// prefix, 2 name word prefix, 3 substring of the name or a shortcode.
    fn score(&self, query: &str) -> Option<u8> {
        self.codes
            .iter()
            .filter_map(|code| {
                if code == query {
                    Some(0)
                } else if code.starts_with(query) {
                    Some(1)
                } else {
                    None
                }
            })
            .min()
            .or_else(|| {
                if self
                    .name
                    .split(|c: char| !c.is_alphanumeric())
                    .any(|word| word.starts_with(query))
                {
                    Some(2)
                } else if self.name.contains(query)
                    || self.codes.iter().any(|code| code.contains(query))
                {
                    Some(3)
                } else {
                    None
                }
            })
    }
}

fn index() -> &'static [Indexed] {
    static INDEX: OnceLock<Vec<Indexed>> = OnceLock::new();
    INDEX.get_or_init(|| {
        emojis::iter()
            .map(|emoji| Indexed {
                emoji,
                codes: emoji.shortcodes().map(str::to_lowercase).collect(),
                name: emoji.name().to_lowercase(),
            })
            .collect()
    })
}

fn match_for(emoji: &'static Emoji, tone: SkinTone, score: u8) -> Option<EmojiMatch> {
    let selected = if tone == SkinTone::Default {
        emoji
    } else {
        emoji.with_skin_tone(tone).unwrap_or(emoji)
    };
    Some(EmojiMatch {
        emoji: selected,
        shortcode: selected.shortcode().or(emoji.shortcode())?,
        score,
    })
}

/// Replace complete known `:shortcode:` tokens outside Markdown inline code.
pub fn replace_shortcodes(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0;
    while cursor < text.len() {
        let rest = &text[cursor..];
        if rest.starts_with('`') {
            let ticks = rest.chars().take_while(|ch| *ch == '`').count();
            if let Some(close) = matching_backtick_run(rest, ticks) {
                let end = cursor + close + ticks;
                out.push_str(&text[cursor..end]);
                cursor = end;
                continue;
            }
            out.push_str(&text[cursor..]);
            break;
        }
        if let Some(after_colon) = rest.strip_prefix(':')
            && let Some(end) = after_colon.find(':')
        {
            let code = &after_colon[..end];
            if valid_shortcode(code)
                && let Some(emoji) = emojis::get_by_shortcode(code)
            {
                out.push_str(emoji.as_str());
                cursor += end + 2;
                continue;
            }
        }
        let ch = rest.chars().next().unwrap_or_default();
        out.push(ch);
        cursor += ch.len_utf8();
    }
    out
}

fn matching_backtick_run(text: &str, ticks: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut cursor = ticks;
    while cursor < bytes.len() {
        if bytes[cursor] != b'`' {
            cursor += 1;
            continue;
        }
        let start = cursor;
        while cursor < bytes.len() && bytes[cursor] == b'`' {
            cursor += 1;
        }
        if cursor - start == ticks {
            return Some(start);
        }
    }
    None
}

/// Detect an unfinished shortcode at the end of text before the caret.
/// The returned byte range includes the opening colon and ends at the caret.
pub fn shortcode_completion(text_before_cursor: &str) -> Option<(std::ops::Range<usize>, String)> {
    let colon = text_before_cursor.rfind(':')?;
    let query = &text_before_cursor[colon + 1..];
    if query.chars().count() < 2 || !valid_shortcode(query) {
        return None;
    }
    let before = text_before_cursor[..colon].chars().next_back();
    if before.is_some_and(|ch| ch.is_alphanumeric() || ch == '_') {
        return None;
    }
    Some((colon..text_before_cursor.len(), query.to_owned()))
}

fn valid_shortcode(code: &str) -> bool {
    !code.is_empty()
        && code
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '+' | '-'))
}

/// Usage history ordered by frequency, then by most recent use.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct EmojiRecents {
    entries: Vec<UsageEntry>,
    #[serde(skip)]
    path: Option<PathBuf>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct UsageEntry {
    emoji: String,
    count: u32,
    last_used: u64,
}

impl EmojiRecents {
    pub const MAX_ENTRIES: usize = 30;

    pub fn new(path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        let parse = |bytes: &[u8]| serde_json::from_slice::<Vec<UsageEntry>>(bytes);
        let (entries, path) = match private_file::read_stored(&path, parse) {
            Stored::Found(entries) => (entries, Some(path)),
            Stored::Missing | Stored::Damaged(_) => (Vec::new(), Some(path)),
            // Left as it is: what is used now counts until Diddy closes.
            Stored::Blocked => (Vec::new(), None),
        };
        let mut recents = Self { entries, path };
        recents.sort_and_cap();
        recents
    }

    pub fn record(&mut self, emoji: &str) -> io::Result<()> {
        if emojis::get(emoji).is_none() {
            return Ok(());
        }
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos() as u64;
        let now = now.max(
            self.entries
                .iter()
                .map(|entry| entry.last_used)
                .max()
                .unwrap_or_default()
                .saturating_add(1),
        );
        if let Some(entry) = self.entries.iter_mut().find(|entry| entry.emoji == emoji) {
            entry.count = entry.count.saturating_add(1);
            entry.last_used = now;
        } else {
            self.entries.push(UsageEntry {
                emoji: emoji.to_owned(),
                count: 1,
                last_used: now,
            });
        }
        self.sort_and_cap();
        self.persist()
    }

    pub fn ranked(&self) -> impl Iterator<Item = &str> {
        self.entries.iter().map(|entry| entry.emoji.as_str())
    }

    fn sort_and_cap(&mut self) {
        self.entries
            .sort_by_key(|entry| (Reverse(entry.count), Reverse(entry.last_used)));
        self.entries.dedup_by(|a, b| a.emoji == b.emoji);
        self.entries.truncate(Self::MAX_ENTRIES);
    }

    fn persist(&self) -> io::Result<()> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        let parent = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        fs::create_dir_all(parent)?;
        let bytes = serde_json::to_vec(&self.entries).map_err(io::Error::other)?;
        let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
        temporary.write_all(&bytes)?;
        temporary
            .persist(path)
            .map(|_| ())
            .map_err(|error| error.error)
    }
}

/// Return a corresponding CLDR group for the picker's tabs.
pub fn group_for_tab(tab: EmojiCategory) -> Option<Group> {
    Some(match tab {
        EmojiCategory::Recent => return None,
        EmojiCategory::Smileys => Group::SmileysAndEmotion,
        EmojiCategory::People => Group::PeopleAndBody,
        EmojiCategory::Animals => Group::AnimalsAndNature,
        EmojiCategory::Food => Group::FoodAndDrink,
        EmojiCategory::Activities => Group::Activities,
        EmojiCategory::Travel => Group::TravelAndPlaces,
        EmojiCategory::Objects => Group::Objects,
        EmojiCategory::Symbols => Group::Symbols,
        EmojiCategory::Flags => Group::Flags,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EmojiCategory {
    Recent,
    Smileys,
    People,
    Animals,
    Food,
    Activities,
    Travel,
    Objects,
    Symbols,
    Flags,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_ranks_shortcode_matches_ahead_of_names() {
        let hits = search("rocket", 20);
        assert_eq!(
            hits.first().and_then(|hit| hit.emoji.shortcode()),
            Some("rocket")
        );
        assert_eq!(hits.first().map(|hit| hit.score), Some(0));
        assert!(hits.windows(2).all(|pair| pair[0].score <= pair[1].score));
    }

    #[test]
    fn the_index_scores_like_lowercasing_each_time() {
        // The score the search gave before the index, lowercasing every
        // emoji's shortcodes and name on each call.
        fn uncached(emoji: &Emoji, query: &str) -> Option<u8> {
            let codes: Vec<String> = emoji.shortcodes().map(str::to_lowercase).collect();
            let name = emoji.name().to_lowercase();
            codes
                .iter()
                .filter_map(|code| {
                    if code == query {
                        Some(0)
                    } else if code.starts_with(query) {
                        Some(1)
                    } else {
                        None
                    }
                })
                .min()
                .or_else(|| {
                    if name
                        .split(|c: char| !c.is_alphanumeric())
                        .any(|word| word.starts_with(query))
                    {
                        Some(2)
                    } else if name.contains(query) || codes.iter().any(|code| code.contains(query))
                    {
                        Some(3)
                    } else {
                        None
                    }
                })
        }
        assert_eq!(index().len(), emojis::iter().count());
        for query in [
            "sm", "smile", "thumb", "rocket", "flag", "united", "x", "face",
        ] {
            for entry in index() {
                assert_eq!(entry.score(query), uncached(entry.emoji, query), "{query}");
            }
        }
    }

    #[test]
    fn shortcode_replacement_skips_code_and_keeps_unknown_codes() {
        assert_eq!(
            replace_shortcodes("hi :rocket: `:smile:` :not_a_real_emoji:"),
            "hi 🚀 `:smile:` :not_a_real_emoji:"
        );
        assert_eq!(
            replace_shortcodes("```:rocket:``` :smile:"),
            "```:rocket:``` 😄"
        );
    }

    #[test]
    fn completion_requires_two_chars_at_token_end() {
        assert_eq!(
            shortcode_completion("hello :roc"),
            Some((6..10, "roc".into()))
        );
        assert_eq!(shortcode_completion(":r"), None);
        assert_eq!(shortcode_completion("word:roc"), None);
    }

    #[test]
    fn recents_are_capped_and_persisted() {
        let dir = std::env::temp_dir().join(format!("diddy-emoji-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let file = dir.join("recent.json");
        let mut recents = EmojiRecents::new(&file);
        for emoji in emojis::iter().take(35) {
            assert!(recents.record(emoji.as_str()).is_ok());
        }
        let first = recents.ranked().next().map(str::to_owned);
        assert!(recents.record("🚀").is_ok());
        assert_eq!(recents.ranked().count(), EmojiRecents::MAX_ENTRIES);
        let loaded = EmojiRecents::new(&file);
        assert_eq!(loaded.ranked().count(), EmojiRecents::MAX_ENTRIES);
        assert_eq!(loaded.ranked().next(), Some("🚀"));
        assert_ne!(first.as_deref(), Some("🚀"));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_recents_file_that_cannot_be_used_is_not_lost() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("recent.json");
        fs::write(&file, "not json").unwrap();
        assert!(EmojiRecents::new(&file).record("🚀").is_ok());
        assert_eq!(
            fs::read_to_string(dir.path().join("recent.json.unreadable")).unwrap(),
            "not json"
        );

        fs::remove_file(&file).unwrap();
        fs::create_dir(&file).unwrap();
        let mut recents = EmojiRecents::new(&file);
        assert!(recents.record("🚀").is_ok());
        assert_eq!(recents.ranked().next(), Some("🚀"));
        assert!(file.is_dir());
    }

    #[test]
    fn recents_use_recency_to_break_frequency_ties() {
        let mut recents = EmojiRecents {
            entries: vec![
                UsageEntry {
                    emoji: "🚀".into(),
                    count: 2,
                    last_used: 10,
                },
                UsageEntry {
                    emoji: "😄".into(),
                    count: 2,
                    last_used: 20,
                },
            ],
            path: None,
        };
        recents.sort_and_cap();
        assert_eq!(recents.ranked().collect::<Vec<_>>(), ["😄", "🚀"]);
    }

    #[test]
    fn search_applies_the_requested_skin_tone() {
        let query = emojis::get("👋")
            .and_then(|emoji| emoji.name().split_whitespace().next())
            .unwrap_or("waving");
        let hits = search_with_skin_tone(query, 1, SkinTone::Medium);
        assert_eq!(hits.first().map(|hit| hit.emoji.as_str()), Some("👋🏽"));
    }
}
