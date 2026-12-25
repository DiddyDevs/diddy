//! Emoji metadata, search, shortcode helpers, and usage history.

use std::cmp::Reverse;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use web_time::{SystemTime, UNIX_EPOCH};

use diddy_core::Mention;
use diddy_core::private_file::{self, Stored};
use emojis::{Emoji, Group, SkinTone};
use gpui::AppContext as _;
use serde::{Deserialize, Serialize};

mod board;
mod grid;
mod picker;
mod sticker_picker;
mod ui;
pub use board::{BoardTab, EmojiBoard, EmojiBoardEvent};
pub use picker::{CustomEmojiPicked, EmojiPicker, EmojiPickerEvent, PickedEmoji};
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
/// One that touches a word (`a:b:c`, `root:x:0`) is no shortcode, as in the
/// autocomplete, and what `mentions` names (people, rooms, custom emoji) stays
/// as it is: the message finds it again by its label.
pub fn replace_shortcodes(text: &str, mentions: &[Mention]) -> String {
    let mut out = String::with_capacity(text.len());
    let mut kept = diddy_core::mention_spans(text, mentions)
        .into_iter()
        .peekable();
    let mut cursor = 0;
    // Where the last emoji ended: the next one may follow without a space.
    let mut emoji_end = None;
    while cursor < text.len() {
        while kept.next_if(|span| span.start < cursor).is_some() {}
        if let Some(span) = kept.next_if(|span| span.start == cursor) {
            out.push_str(&text[span.clone()]);
            cursor = span.end;
            emoji_end = text[span].ends_with(':').then_some(cursor);
            continue;
        }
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
        if let Some(code) = leading_code(rest)
            && (emoji_end == Some(cursor) || may_precede_code(&text[..cursor]))
            && let Some(emoji) = emojis::get_by_shortcode(code)
        {
            let end = cursor + code.len() + 2;
            let named_next = kept.peek().is_some_and(|span| span.start == end);
            if named_next || may_follow_code(&text[end..]) {
                out.push_str(emoji.as_str());
                cursor = end;
                emoji_end = Some(end);
                continue;
            }
        }
        let ch = rest.chars().next().unwrap_or_default();
        out.push(ch);
        cursor += ch.len_utf8();
    }
    out
}

/// The `cat` of a text that starts with `:cat:`.
fn leading_code(text: &str) -> Option<&str> {
    let (code, _) = text.strip_prefix(':')?.split_once(':')?;
    valid_shortcode(code).then_some(code)
}

/// Whether a colon after `before` belongs to a word. An underscore belongs to
/// the word next to it (`snake_`) or is Markdown around the shortcode.
fn touches_word(before: &str) -> bool {
    before
        .trim_end_matches('_')
        .ends_with(char::is_alphanumeric)
}

/// Whether a shortcode can start after `before`: not in a word, nor with the
/// second colon of `std::cat::Cat`.
fn may_precede_code(before: &str) -> bool {
    !touches_word(before) && !before.ends_with(':')
}

/// Whether a shortcode can end before `after`: no word goes on there, and a
/// colon only as the start of the next code (`:cat::dog:`).
fn may_follow_code(after: &str) -> bool {
    if after.starts_with(':') {
        return leading_code(after).is_some();
    }
    !after
        .trim_start_matches('_')
        .starts_with(char::is_alphanumeric)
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
    if touches_word(&text_before_cursor[..colon]) {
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
        if !self.record_in_memory(emoji) {
            return Ok(());
        }
        self.persist()
    }

    /// Updates the in-memory usage history without touching disk. Returns
    /// whether `emoji` was recognized and recorded.
    pub fn record_in_memory(&mut self, emoji: &str) -> bool {
        if emojis::get(emoji).is_none() {
            return false;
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
        true
    }

    /// Merges disk-loaded entries beneath any picks recorded before the load
    /// finished, adopting the file path (or `None` when blocked).
    fn merge_loaded(&mut self, loaded: Self) {
        self.path = loaded.path;
        for entry in loaded.entries {
            if let Some(existing) = self
                .entries
                .iter_mut()
                .find(|existing| existing.emoji == entry.emoji)
            {
                existing.count = existing.count.saturating_add(entry.count);
                existing.last_used = existing.last_used.max(entry.last_used);
            } else {
                self.entries.push(entry);
            }
        }
        self.sort_and_cap();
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

    fn encode_persist(&self) -> io::Result<Option<(PathBuf, Vec<u8>)>> {
        let Some(path) = &self.path else {
            return Ok(None);
        };
        let bytes = serde_json::to_vec(&self.entries).map_err(io::Error::other)?;
        Ok(Some((path.clone(), bytes)))
    }

    fn persist(&self) -> io::Result<()> {
        let Some((path, bytes)) = self.encode_persist()? else {
            return Ok(());
        };
        persist_bytes(&path, &bytes)
    }
}

fn persist_bytes(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    temporary.write_all(bytes)?;
    temporary
        .persist(path)
        .map(|_| ())
        .map_err(|error| error.error)
}

/// Process-wide in-memory cache of [`EmojiRecents`] so opening a menu or
/// picker and picking an emoji never block the UI thread on disk I/O.
#[derive(Default)]
struct RecentsStore {
    path: Option<PathBuf>,
    recents: EmojiRecents,
    loaded: bool,
    loading: bool,
    /// Pending local picks made before the initial background read completed.
    dirty_before_load: bool,
    /// Serializes background writes so an older write cannot overwrite a newer one.
    write_lock: std::sync::Arc<std::sync::Mutex<()>>,
}

impl gpui::Global for RecentsStore {}

/// Warms the cached recent emojis from `path` in the background.
pub fn prepare_recents(path: PathBuf, cx: &mut gpui::App) {
    let store = cx.default_global::<RecentsStore>();
    if store.path.as_ref() == Some(&path) && (store.loaded || store.loading) {
        return;
    }
    store.path = Some(path.clone());
    store.recents = EmojiRecents {
        entries: Vec::new(),
        path: Some(path.clone()),
    };
    store.loaded = false;
    store.loading = true;
    store.dirty_before_load = false;
    let load_path = path.clone();
    let load = cx.background_spawn(async move { EmojiRecents::new(load_path) });
    cx.spawn(async move |cx| {
        let loaded = load.await;
        let flush = cx.update(|cx| {
            let store = cx.default_global::<RecentsStore>();
            if store.path.as_ref() != Some(&path) {
                return None;
            }
            store.recents.merge_loaded(loaded);
            store.loaded = true;
            store.loading = false;
            let flush = store
                .dirty_before_load
                .then(|| {
                    store.dirty_before_load = false;
                    store
                        .recents
                        .encode_persist()
                        .ok()
                        .flatten()
                        .map(|(p, bytes)| (p, bytes, store.write_lock.clone()))
                })
                .flatten();
            cx.refresh_windows();
            flush
        });
        if let Some((path, bytes, lock)) = flush {
            cx.background_spawn(async move {
                let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
                let _ = persist_bytes(&path, &bytes);
            })
            .detach();
        }
    })
    .detach();
}

/// Returns the cached recent emojis for `path` without touching disk on the UI
/// thread, kicking off a background load on the first call.
pub fn cached_recents(path: PathBuf, cx: &mut gpui::App) -> Vec<String> {
    prepare_recents(path, cx);
    cx.global::<RecentsStore>()
        .recents
        .ranked()
        .map(str::to_owned)
        .collect()
}

/// Records `emoji` in memory immediately and persists the updated history on
/// a background thread.
pub fn record_recent(path: PathBuf, emoji: &str, cx: &mut gpui::App) {
    prepare_recents(path, cx);
    let write = {
        let store = cx.default_global::<RecentsStore>();
        if !store.recents.record_in_memory(emoji) {
            return;
        }
        if !store.loaded {
            store.dirty_before_load = true;
            return;
        }
        store
            .recents
            .encode_persist()
            .ok()
            .flatten()
            .map(|(p, bytes)| (p, bytes, store.write_lock.clone()))
    };
    if let Some((path, bytes, lock)) = write {
        cx.background_spawn(async move {
            let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
            let _ = persist_bytes(&path, &bytes);
        })
        .detach();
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
            replace_shortcodes("hi :rocket: `:smile:` :not_a_real_emoji:", &[]),
            "hi 🚀 `:smile:` :not_a_real_emoji:"
        );
        assert_eq!(
            replace_shortcodes("```:rocket:``` :smile:", &[]),
            "```:rocket:``` 😄"
        );
    }

    #[test]
    fn a_shortcode_inside_a_word_is_text() {
        for text in [
            "root:x:0:0:root:/root:/bin/sh",
            "a:b:c",
            "a:b: c",
            "12:a:30",
            "std::cat::Cat",
            "::1:a:b",
            "snake_:x:",
            ":x:_y",
            ":x:y",
            "Größe:x:",
        ] {
            assert_eq!(replace_shortcodes(text, &[]), text);
        }
    }

    #[test]
    fn shortcodes_next_to_each_other_and_to_punctuation_are_emoji() {
        for (text, sent) in [
            (":cat::dog:", "🐱🐶"),
            (":cat::dog: :cat:", "🐱🐶 🐱"),
            (":cat::not_a_real_emoji:", "🐱:not_a_real_emoji:"),
            (":cat:🐶:cat:", "🐱🐶🐱"),
            ("(:cat:), **:cat:**!", "(🐱), **🐱**!"),
            ("_so good :cat:_ _:cat: yes_", "_so good 🐱_ _🐱 yes_"),
            (":) :cat: :D", ":) 🐱 :D"),
            ("yes: :cat:\n:dog:", "yes: 🐱\n🐶"),
        ] {
            assert_eq!(replace_shortcodes(text, &[]), sent);
        }
    }

    #[test]
    fn what_a_message_names_keeps_its_shortcodes() {
        let named = |label: &str, target: &str| Mention {
            label: label.into(),
            target: target.into(),
        };
        let mentions = [
            named(":fire:", "mxc://example.org/fire"),
            named("@Al :cat: Smith", "@al:example.org"),
        ];
        for (text, sent) in [
            (":fire: :cat:", ":fire: 🐱"),
            (":cat::fire::cat:", "🐱:fire:🐱"),
            ("hi @Al :cat: Smith :dog:", "hi @Al :cat: Smith 🐶"),
            // In code nothing is named, and nothing is replaced either.
            ("`:fire:` :fire:", "`:fire:` :fire:"),
        ] {
            assert_eq!(replace_shortcodes(text, &mentions), sent);
        }
        // Not chosen for this message: the standard emoji.
        assert_eq!(replace_shortcodes(":fire:", &[]), "🔥");
    }

    #[test]
    fn completion_requires_two_chars_at_token_end() {
        assert_eq!(
            shortcode_completion("hello :roc"),
            Some((6..10, "roc".into()))
        );
        assert_eq!(shortcode_completion(":r"), None);
        assert_eq!(shortcode_completion("word:roc"), None);
        assert_eq!(shortcode_completion("snake_:roc"), None);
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

    #[test]
    fn merge_loaded_combines_counts_and_keeps_picks_made_before_load() {
        let mut live = EmojiRecents::default();
        assert!(live.record_in_memory("🚀"));
        let loaded = EmojiRecents {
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
            path: Some(PathBuf::from("/tmp/recents.json")),
        };
        live.merge_loaded(loaded);
        assert_eq!(live.ranked().collect::<Vec<_>>(), ["🚀", "😄"]);
        assert_eq!(live.entries[0].count, 3);
        assert_eq!(live.path, Some(PathBuf::from("/tmp/recents.json")));
    }
}
