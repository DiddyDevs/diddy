//! The spell checker as a GPUI global: the user's own words ("Add to
//! dictionary"), kept in a text file next to the settings, and the
//! dictionaries, loaded once in the background with the first text that
//! asks for spell checking (#594), not at start. Text inputs that check
//! spelling ask [`checker`] while drawing; it is `None` until the
//! dictionaries are loaded and while "Spell Checking" is off.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use diddy_core::private_file::{self, Stored};
use diddy_spell::{Speller, personal};
use gpui::{App, AppContext as _, Global};

use crate::settings;
use crate::state::AppState;

/// One toast for all words that could not be saved.
const NOT_SAVED_KEY: &str = "dictionary-not-saved";

#[derive(Default)]
struct Spelling {
    speller: Option<Arc<Speller>>,
    own: Arc<BTreeSet<String>>,
    path: PathBuf,
    /// The list at `path` could not be read: it is not written.
    blocked: bool,
    /// Bumped whenever the answer for some word can change.
    generation: u64,
    /// Whether the dictionaries are loading or loaded, so the background
    /// load starts once (#594).
    loading: bool,
}

impl Global for Spelling {}

/// What a text input needs to check its text.
#[derive(Clone)]
pub struct Checker {
    pub speller: Arc<Speller>,
    pub own: Arc<BTreeSet<String>>,
    /// Changes when the dictionaries load or a word is added, so cached
    /// results are thrown away.
    pub generation: u64,
}

/// Reads the user's word list from `path`. The dictionaries of the system
/// language (and English) load with the first text that asks for spell
/// checking, see [`ensure_dictionaries`].
pub fn init(path: PathBuf, cx: &mut App) {
    let (own, blocked) = read_words(&path);
    cx.set_global(Spelling {
        speller: None,
        own: Arc::new(own),
        path,
        blocked,
        generation: 0,
        loading: false,
    });
}

/// The words of the list at `path`, and whether it must be left as it is. A
/// list that is not text is kept as a copy before the next word replaces it.
fn read_words(path: &Path) -> (BTreeSet<String>, bool) {
    let parse = |bytes: &[u8]| std::str::from_utf8(bytes).map(personal::parse);
    match private_file::read_stored(path, parse) {
        Stored::Found(words) => (words, false),
        Stored::Missing | Stored::Damaged(_) => (BTreeSet::new(), false),
        Stored::Blocked => (BTreeSet::new(), true),
    }
}

/// Writes the list, unless it is one that must not be replaced.
fn write_words(path: &Path, blocked: bool, text: &str) -> std::io::Result<()> {
    if blocked {
        return Err(std::io::Error::other("the word list could not be read"));
    }
    private_file::write(path, text)
}

/// Loads the dictionaries once, the first time spell checking is on (#594):
/// parsing them costs a few megabytes of memory and time, and many sessions
/// never type. Until they arrive [`checker`] answers `None`, so nothing is
/// underlined; when they do, the generation moves on and every window
/// redraws, so text already there — a restored draft, say — gets checked.
/// Inputs call this while rendering text that would be checked; the settings
/// decide, and a later turn-on of "Spell Checking" loads them then.
pub fn ensure_dictionaries(cx: &mut App) {
    let Some(store) = cx.try_global::<settings::GlobalSettings>() else {
        return;
    };
    if !store.0.read(cx).settings().spell_check {
        return;
    }
    let Some(spelling) = cx.try_global::<Spelling>() else {
        return;
    };
    if spelling.speller.is_some() || spelling.loading {
        return;
    }
    cx.global_mut::<Spelling>().loading = true;
    let load = cx.background_spawn(async move {
        let locale = diddy_spell::system_locale();
        Speller::load(&diddy_spell::languages_for(locale.as_deref()))
    });
    cx.spawn(async move |cx| match load.await {
        Ok(speller) => cx.update(|cx| {
            let spelling = cx.global_mut::<Spelling>();
            spelling.speller = Some(Arc::new(speller));
            spelling.generation += 1;
            cx.refresh_windows();
        }),
        Err(err) => tracing::warn!("spell checking is unavailable: {err}"),
    })
    .detach();
}

/// The checker, if spell checking is on and the dictionaries are loaded.
pub fn checker(cx: &App) -> Option<Checker> {
    let store = cx.try_global::<settings::GlobalSettings>()?;
    if !store.0.read(cx).settings().spell_check {
        return None;
    }
    let spelling = cx.try_global::<Spelling>()?;
    Some(Checker {
        speller: spelling.speller.clone()?,
        own: spelling.own.clone(),
        generation: spelling.generation,
    })
}

/// "Add to dictionary": the word is no longer underlined anywhere, now and
/// after a restart. When it cannot be saved, a notice says that it is only
/// accepted until Diddy closes.
pub fn add_word(word: &str, cx: &mut App) {
    let Some(spelling) = cx.try_global::<Spelling>() else {
        return;
    };
    let mut own = (*spelling.own).clone();
    if !personal::add(&mut own, word) {
        return;
    }
    let text = personal::serialize(&own);
    let path = spelling.path.clone();
    let blocked = spelling.blocked;
    let word = word.trim().to_owned();
    let spelling = cx.global_mut::<Spelling>();
    spelling.own = Arc::new(own);
    spelling.generation += 1;
    let write = cx.background_spawn(async move { write_words(&path, blocked, &text) });
    cx.spawn(async move |cx| {
        let Err(err) = write.await else {
            return;
        };
        tracing::warn!("saving the spelling word list failed: {err}");
        cx.update(|cx| {
            AppState::global(cx).update(cx, |state, cx| {
                state.show_notice(
                    NOT_SAVED_KEY,
                    diddy_i18n::t!("Personal dictionary").to_owned(),
                    diddy_i18n::t!(
                        "“{{word}}” was not saved and is only accepted until you close Diddy.",
                        word = word
                    )
                    .to_owned(),
                    cx,
                );
            });
        });
    })
    .detach();
    cx.refresh_windows();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_word_list_that_cannot_be_used_is_not_lost() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(personal::FILE_NAME);

        std::fs::write(&path, b"caf\xe9\n").unwrap();
        let (words, blocked) = read_words(&path);
        assert!(words.is_empty() && !blocked);
        write_words(&path, blocked, "new\n").unwrap();
        let kept = dir
            .path()
            .join(format!("{}.unreadable", personal::FILE_NAME));
        assert_eq!(std::fs::read(kept).unwrap(), b"caf\xe9\n");

        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        let (_, blocked) = read_words(&path);
        assert!(blocked);
        assert!(write_words(&path, blocked, "new\n").is_err());
    }
}
