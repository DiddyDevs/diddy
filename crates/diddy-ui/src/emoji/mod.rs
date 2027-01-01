//! Emoji metadata, search, shortcode helpers, and usage history.

use std::cmp::Reverse;
use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use web_time::{SystemTime, UNIX_EPOCH};

use diddy_core::Mention;
use diddy_core::private_file::{self, Stored};
use diddy_core::settings::EmojiTone;
use emojis::{Emoji, Group, SkinTone};
use gpui::AppContext as _;
use serde::{Deserialize, Serialize};

mod board;
mod drawn;
mod grid;
mod picker;
mod sticker_picker;
mod ui;
mod words;
use words::{Further, Local, LocalMatch};

pub use board::{BoardTab, EmojiBoard, EmojiBoardEvent};
pub use drawn::look_at_fonts;
pub use picker::{CustomEmojiPicked, EmojiPicker, EmojiPickerEvent, PickedEmoji};
pub use sticker_picker::{StickerPicker, StickerPickerEvent, sticker_board_packs};

/// The skin tone chosen in a picker, for every emoji that comes in several.
pub fn tone(cx: &gpui::App) -> SkinTone {
    skin_tone(crate::settings::get(cx).emoji_skin_tone)
}

fn skin_tone(tone: EmojiTone) -> SkinTone {
    match tone {
        EmojiTone::Default => SkinTone::Default,
        EmojiTone::Light => SkinTone::Light,
        EmojiTone::MediumLight => SkinTone::MediumLight,
        EmojiTone::Medium => SkinTone::Medium,
        EmojiTone::MediumDark => SkinTone::MediumDark,
        EmojiTone::Dark => SkinTone::Dark,
    }
}

/// `emoji` in `tone`, if it comes in tones. The default tone leaves it as it is.
fn in_tone(emoji: &'static Emoji, tone: SkinTone) -> &'static Emoji {
    if tone == SkinTone::Default {
        return emoji;
    }
    emoji.with_skin_tone(tone).unwrap_or(emoji)
}

/// [`in_tone`] for an emoji given as text. Anything else stays as it is.
pub fn with_tone(emoji: &str, tone: SkinTone) -> String {
    emojis::get(emoji).map_or_else(
        || emoji.to_owned(),
        |known| in_tone(known, tone).as_str().to_owned(),
    )
}

/// What the history counts a use of `emoji` under: a standard emoji without its
/// skin tone, or the address of a picture. `None` for anything else.
pub(crate) fn history_key(emoji: &str) -> Option<&str> {
    if emoji.starts_with("mxc://") {
        return Some(emoji);
    }
    let known = emojis::get(emoji)?;
    Some(
        known
            .with_skin_tone(SkinTone::Default)
            .unwrap_or(known)
            .as_str(),
    )
}

/// A search hit. The emoji reference is static data bundled in the `emojis` crate.
#[derive(Clone, Copy, Debug)]
pub struct EmojiMatch {
    pub emoji: &'static Emoji,
    pub shortcode: &'static str,
    pub rank: Rank,
}

impl EmojiMatch {
    /// What sorts the hits. Many emoji are some "Herz"; the plain one has few
    /// words in its name and a short shortcode ("rotes Herz", `:heart:`).
    fn order(&self) -> (Rank, usize) {
        match self.rank {
            Rank::Local(LocalMatch::Name { words }) => (
                Rank::Local(LocalMatch::Name { words: 0 }),
                words + self.shortcode.len(),
            ),
            rank => (rank, 0),
        }
    }
}

/// How well an emoji matches a search, the best first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Rank {
    Shortcode,
    /// A shortcode of the previous client.
    FurtherShortcode,
    /// A whole word in the language on screen.
    Local(LocalMatch),
    ShortcodePrefix,
    FurtherShortcodePrefix,
    /// The start of a word in the language on screen.
    LocalPrefix,
    NamePrefix,
    KeywordPrefix,
    Inside,
    /// Nothing was searched for.
    Listed,
}

/// Search shortcodes, names and keywords in English and in the language on
/// screen. [`Rank`] says which come first; CLDR order breaks ties.
pub fn search(query: &str, limit: usize) -> Vec<EmojiMatch> {
    search_with_skin_tone(query, limit, SkinTone::Default)
}

/// Search while selecting the requested tone for supported emoji.
pub fn search_with_skin_tone(query: &str, limit: usize, tone: SkinTone) -> Vec<EmojiMatch> {
    search_in(&diddy_i18n::active_language(), query, limit, tone)
}

fn search_in(language: &str, query: &str, limit: usize, tone: SkinTone) -> Vec<EmojiMatch> {
    if limit == 0 {
        return Vec::new();
    }
    let query = query.trim().trim_matches(':').to_lowercase();
    if query.is_empty() {
        return emojis::iter()
            .filter(|emoji| drawn::is_offered(emoji))
            .take(limit)
            .filter_map(|emoji| match_for(emoji, tone, Rank::Listed))
            .collect();
    }

    let local = words::local(language);
    let mut hits = Vec::new();
    for (at, entry) in index().iter().enumerate() {
        if !drawn::is_offered(entry.emoji) {
            continue;
        }
        let local = local.and_then(|local| local.get(at)?.as_ref());
        if let Some(rank) = entry.rank(&query, local)
            && let Some(hit) = match_for(entry.emoji, tone, rank)
        {
            hits.push(hit);
        }
    }
    hits.sort_by_key(|hit| hit.order());
    hits.truncate(limit);
    hits
}

/// The name of an emoji in the language on screen, else in English.
pub fn name(emoji: &'static Emoji) -> &'static str {
    name_in(&diddy_i18n::active_language(), emoji)
}

fn name_in(language: &str, emoji: &'static Emoji) -> &'static str {
    // Another skin tone is not in the list; the plain hand has the name.
    let listed = emoji.with_skin_tone(SkinTone::Default).unwrap_or(emoji);
    words::local(language)
        .and_then(|local| {
            let at = index().iter().position(|entry| entry.emoji == listed)?;
            Some(local.get(at)?.as_ref()?.name)
        })
        .unwrap_or(emoji.name())
}

/// An emoji with its shortcodes and name in lowercase. Search runs on every
/// keystroke after `:` and in the picker, so the lowercasing is done once.
struct Indexed {
    emoji: &'static Emoji,
    codes: Vec<String>,
    name: String,
    further: Further,
}

impl Indexed {
    /// How well `query` (lowercase) matches the emoji, called `local` in the
    /// language on screen.
    fn rank(&self, query: &str, local: Option<&Local>) -> Option<Rank> {
        let codes = || self.codes.iter().map(String::as_str);
        let further = || self.further.codes();
        let local = local.and_then(|local| local.find(query));
        if codes().any(|code| code == query) {
            Some(Rank::Shortcode)
        } else if further().any(|code| code == query) {
            Some(Rank::FurtherShortcode)
        } else if let Some(found @ (LocalMatch::Name { .. } | LocalMatch::Keyword)) = local {
            Some(Rank::Local(found))
        } else if codes().any(|code| code.starts_with(query)) {
            Some(Rank::ShortcodePrefix)
        } else if further().any(|code| code.starts_with(query)) {
            Some(Rank::FurtherShortcodePrefix)
        } else if local == Some(LocalMatch::Prefix) {
            Some(Rank::LocalPrefix)
        } else if words::starts_a_word(&self.name, query) {
            Some(Rank::NamePrefix)
        } else if words::starts_a_word(self.further.keywords, query) {
            Some(Rank::KeywordPrefix)
        } else if local.is_some()
            || self.name.contains(query)
            || codes().any(|code| code.contains(query))
            || further().any(|code| code.contains(query))
        {
            Some(Rank::Inside)
        } else {
            None
        }
    }
}

fn index() -> &'static [Indexed] {
    static INDEX: OnceLock<Vec<Indexed>> = OnceLock::new();
    INDEX.get_or_init(|| {
        emojis::iter()
            .zip(words::further())
            .map(|(emoji, further)| Indexed {
                emoji,
                codes: emoji.shortcodes().map(str::to_lowercase).collect(),
                name: emoji.name().to_lowercase(),
                further,
            })
            .collect()
    })
}

fn match_for(emoji: &'static Emoji, tone: SkinTone, rank: Rank) -> Option<EmojiMatch> {
    let selected = in_tone(emoji, tone);
    Some(EmojiMatch {
        emoji: selected,
        shortcode: selected.shortcode().or(emoji.shortcode())?,
        rank,
    })
}

/// Replace complete known `:shortcode:` tokens outside Markdown inline code.
/// One that touches a word (`a:b:c`, `root:x:0`) is no shortcode, as in the
/// autocomplete, and what `mentions` names (people, rooms, custom emoji) stays
/// as it is: the message finds it again by its label. An emoji that comes in
/// skin tones gets `tone`; one that already stands in the text stays.
pub fn replace_shortcodes(text: &str, mentions: &[Mention], tone: SkinTone) -> String {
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
            && let Some(emoji) = words::by_shortcode(code)
        {
            let end = cursor + code.len() + 2;
            let named_next = kept.peek().is_some_and(|span| span.start == end);
            if named_next || may_follow_code(&text[end..]) {
                out.push_str(in_tone(emoji, tone).as_str());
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
    pub const MAX_ENTRIES: usize = 100;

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
    /// whether `emoji` was recognized and recorded: a standard emoji, counted
    /// without its skin tone, or the `mxc://` address of a picture.
    pub fn record_in_memory(&mut self, emoji: &str) -> bool {
        let Some(emoji) = history_key(emoji) else {
            return false;
        };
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
        self.entries.extend(loaded.entries);
        self.sort_and_cap();
    }

    /// Every emoji and picture used, the most used first.
    pub fn ranked(&self) -> impl Iterator<Item = &str> {
        self.entries.iter().map(|entry| entry.emoji.as_str())
    }

    /// The standard emoji of [`Self::ranked`], in `tone`.
    pub fn standard_ranked(&self, tone: SkinTone) -> impl Iterator<Item = &'static str> {
        self.ranked()
            .filter_map(emojis::get)
            .map(move |emoji| in_tone(emoji, tone).as_str())
    }

    /// One entry for each emoji, whatever tones it was stored with. Over the
    /// limit the one used longest ago goes, so that a new one always gets in.
    /// They are shown by how often, then how recently, they were used.
    fn sort_and_cap(&mut self) {
        let mut seen = HashMap::<String, usize>::new();
        let mut entries: Vec<UsageEntry> = Vec::new();
        for mut entry in std::mem::take(&mut self.entries) {
            if let Some(key) = history_key(&entry.emoji)
                && key != entry.emoji
            {
                entry.emoji = key.to_owned();
            }
            match seen.entry(entry.emoji.clone()) {
                Entry::Occupied(at) => {
                    let kept: &mut UsageEntry = &mut entries[*at.get()];
                    kept.count = kept.count.saturating_add(entry.count);
                    kept.last_used = kept.last_used.max(entry.last_used);
                }
                Entry::Vacant(slot) => {
                    slot.insert(entries.len());
                    entries.push(entry);
                }
            }
        }
        if entries.len() > Self::MAX_ENTRIES {
            entries.sort_by_key(|entry| Reverse(entry.last_used));
            entries.truncate(Self::MAX_ENTRIES);
        }
        entries.sort_by_key(|entry| (Reverse(entry.count), Reverse(entry.last_used)));
        self.entries = entries;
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

/// Keep a separate history for each profile. Switching away while it loads
/// must neither discard its pending picks nor start another load on return.
#[derive(Default)]
struct RecentsStore(std::collections::HashMap<PathBuf, History>);
impl gpui::Global for RecentsStore {}

#[derive(Default)]
struct History {
    recents: EmojiRecents,
    writes: Writes,
}

/// Only one snapshot of a given history may be in flight. Picks during
/// a read or a write go into the next snapshot, in their original order.
#[derive(Clone, Debug, Default)]
struct Writes {
    loaded: bool,
    dirty: bool,
    writing: bool,
}

impl Writes {
    fn start(&mut self) -> bool {
        if self.loaded && self.dirty && !self.writing {
            self.writing = true;
            self.dirty = false;
            return true;
        }
        false
    }
}

#[cfg(test)]
mod spec;

/// Warms the cached recent emojis from `path` in the background.
pub fn prepare_recents(path: PathBuf, cx: &mut gpui::App) {
    let store = cx.default_global::<RecentsStore>();
    let Entry::Vacant(slot) = store.0.entry(path.clone()) else {
        return;
    };
    slot.insert(History::default());
    let load_path = path.clone();
    let load = cx.background_spawn(async move { EmojiRecents::new(load_path) });
    cx.spawn(async move |cx| {
        let loaded = load.await;
        cx.update(|cx| {
            let history = history(&path, cx);
            history.recents.merge_loaded(loaded);
            history.writes.loaded = true;
            flush(path, cx);
            cx.refresh_windows();
        });
    })
    .detach();
}

fn history<'a>(path: &Path, cx: &'a mut gpui::App) -> &'a mut History {
    cx.default_global::<RecentsStore>()
        .0
        .get_mut(path)
        .expect("prepared history")
}

fn flush(path: PathBuf, cx: &mut gpui::App) {
    let current = history(&path, cx);
    if !current.writes.start() {
        return;
    }
    let snapshot = current.recents.clone();
    let write = cx.background_spawn(async move { snapshot.persist() });
    cx.spawn(async move |cx| {
        if let Err(error) = write.await {
            tracing::warn!("cannot save recent emoji: {error}");
        }
        cx.update(|cx| {
            history(&path, cx).writes.writing = false;
            flush(path, cx);
        });
    })
    .detach();
}

/// The history of `path`, the most used first, once it is read. Never blocks.
pub fn loaded_recents(path: PathBuf, cx: &mut gpui::App) -> Option<Vec<String>> {
    prepare_recents(path.clone(), cx);
    let history = history(&path, cx);
    history
        .writes
        .loaded
        .then(|| history.recents.ranked().map(str::to_owned).collect())
}

/// The standard emoji used most, in the chosen skin tone. Never blocks: empty
/// until the history is read.
pub fn standard_recents(path: PathBuf, cx: &mut gpui::App) -> Vec<String> {
    let tone = tone(cx);
    prepare_recents(path.clone(), cx);
    history(&path, cx)
        .recents
        .standard_ranked(tone)
        .map(str::to_owned)
        .collect()
}

pub fn record_recent(path: PathBuf, emoji: &str, cx: &mut gpui::App) {
    prepare_recents(path.clone(), cx);
    let history = history(&path, cx);
    if history.recents.record_in_memory(emoji) {
        history.writes.dirty = true;
        flush(path, cx);
    }
}

/// Return the corresponding CLDR group for a picker tab.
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

    /// [`replace_shortcodes`] without a chosen skin tone.
    fn replaced(text: &str, mentions: &[Mention]) -> String {
        replace_shortcodes(text, mentions, SkinTone::Default)
    }

    fn used(emoji: &str, count: u32, last_used: u64) -> UsageEntry {
        UsageEntry {
            emoji: emoji.into(),
            count,
            last_used,
        }
    }

    #[test]
    fn a_typed_shortcode_gets_the_chosen_skin_tone() {
        let sent = replace_shortcodes(":wave: :rocket: `:wave:` 👋", &[], SkinTone::Medium);
        assert_eq!(sent, "👋🏽 🚀 `:wave:` 👋");
    }

    #[test]
    fn a_new_emoji_gets_into_a_full_history() {
        let others: Vec<_> = emojis::iter()
            .take(EmojiRecents::MAX_ENTRIES)
            .map(|emoji| emoji.as_str())
            .collect();
        let mut recents = EmojiRecents {
            // The first one was used longest ago, and most often.
            entries: others
                .iter()
                .enumerate()
                .map(|(at, emoji)| used(emoji, if at == 0 { 9 } else { 2 }, at as u64 + 1))
                .collect(),
            path: None,
        };
        assert!(recents.record_in_memory("🚀"));
        let kept: Vec<_> = recents.ranked().collect();
        assert_eq!(kept.len(), EmojiRecents::MAX_ENTRIES);
        assert!(kept.contains(&"🚀"));
        assert!(!kept.contains(&others[0]));
        assert!(kept.contains(&others[1]));
    }

    #[test]
    fn skin_tones_are_counted_as_one_emoji() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("recent.json");
        let stored = vec![used("👋🏽", 2, 10), used("😄", 4, 30), used("👋", 3, 20)];
        fs::write(&file, serde_json::to_vec(&stored).unwrap()).unwrap();
        let mut recents = EmojiRecents::new(&file);
        assert_eq!(recents.ranked().collect::<Vec<_>>(), ["👋", "😄"]);
        assert_eq!(
            (recents.entries[0].count, recents.entries[0].last_used),
            (5, 20)
        );
        assert!(recents.record_in_memory("👋🏿"));
        assert_eq!(recents.entries[0].count, 6);
        assert_eq!(recents.ranked().count(), 2);
    }

    #[test]
    fn pictures_are_kept_and_are_no_standard_emoji() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("recent.json");
        let mut recents = EmojiRecents::new(&file);
        for key in ["👋", "mxc://example.org/party", "mxc://example.org/party"] {
            assert!(recents.record(key).is_ok());
        }
        assert!(!recents.record_in_memory("no emoji"));
        let loaded = EmojiRecents::new(&file);
        assert_eq!(
            loaded.ranked().collect::<Vec<_>>(),
            ["mxc://example.org/party", "👋"]
        );
        assert_eq!(
            loaded.standard_ranked(SkinTone::Dark).collect::<Vec<_>>(),
            ["👋🏿"]
        );
    }

    #[test]
    fn search_ranks_shortcode_matches_ahead_of_names() {
        let hits = search("rocket", 20);
        assert_eq!(
            hits.first().and_then(|hit| hit.emoji.shortcode()),
            Some("rocket")
        );
        assert_eq!(hits.first().map(|hit| hit.rank), Some(Rank::Shortcode));
        assert!(hits.windows(2).all(|pair| pair[0].rank <= pair[1].rank));
    }

    fn best(language: &str, query: &str) -> Option<&'static str> {
        search_in(language, query, 1, SkinTone::Default)
            .first()
            .map(|hit| hit.emoji.as_str())
    }

    #[test]
    fn an_emoji_is_found_by_keywords_and_shortcodes_of_the_previous_client() {
        for (query, emoji) in [
            ("slight_smile", "🙂"),
            ("thumbs_up", "👍"),
            ("lmao", "😂"),
            ("heart", "❤️"),
            ("cat", "🐱"),
        ] {
            assert_eq!(best("en", query), Some(emoji), "{query}");
            assert_eq!(best("de", query), Some(emoji), "{query}");
        }
        let puppies = search_in("en", "puppy", 5, SkinTone::Default);
        assert!(puppies.iter().any(|hit| hit.emoji.as_str() == "🐶"));
    }

    #[test]
    fn an_emoji_is_found_in_the_language_on_screen() {
        for (query, emoji) in [
            ("Herz", "❤️"),
            ("Daumen", "👍"),
            ("Hund", "🐕"),
            ("Auto", "🚗"),
            ("freudentränen", "😂"),
            ("Feuer", "🔥"),
            ("Deutschland", "🇩🇪"),
        ] {
            assert_eq!(best("de", query), Some(emoji), "{query}");
        }
        assert_eq!(best("en", "Daumen"), None);
    }

    #[test]
    fn an_emoji_is_named_in_the_language_on_screen() {
        let heart = emojis::get("❤️").unwrap();
        assert_eq!(name_in("en", heart), "red heart");
        assert_eq!(name_in("de", heart), "rotes Herz");
        let wave = emojis::get("👋🏽").unwrap();
        assert_eq!(name_in("de", wave), "winkende Hand");
    }

    #[test]
    fn shortcode_replacement_skips_code_and_keeps_unknown_codes() {
        assert_eq!(
            replaced("hi :rocket: `:smile:` :not_a_real_emoji:", &[]),
            "hi 🚀 `:smile:` :not_a_real_emoji:"
        );
        assert_eq!(replaced(":slight_smile: :no:", &[]), "🙂 :no:");
        assert_eq!(replaced("```:rocket:``` :smile:", &[]), "```:rocket:``` 😄");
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
            assert_eq!(replaced(text, &[]), text);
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
            assert_eq!(replaced(text, &[]), sent);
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
            assert_eq!(replaced(text, &mentions), sent);
        }
        // Not chosen for this message: the standard emoji.
        assert_eq!(replaced(":fire:", &[]), "🔥");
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
    fn recents_ignore_nonadjacent_duplicates() {
        let mut recent = EmojiRecents::default();
        for (emoji, count) in [("😀", 3), ("🐈", 2), ("😀", 1)] {
            recent.entries.push(UsageEntry {
                emoji: emoji.into(),
                count,
                last_used: 0,
            });
        }
        recent.sort_and_cap();
        assert_eq!(recent.ranked().collect::<Vec<_>>(), ["😀", "🐈"]);
    }

    #[test]
    fn recents_are_capped_and_persisted() {
        let dir = std::env::temp_dir().join(format!("diddy-emoji-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let file = dir.join("recent.json");
        let mut recents = EmojiRecents::new(&file);
        for emoji in emojis::iter().take(EmojiRecents::MAX_ENTRIES + 5) {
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
