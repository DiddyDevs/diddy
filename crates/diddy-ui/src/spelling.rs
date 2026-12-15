//! The spell checker as a GPUI global: the user's own words ("Add to
//! dictionary"), kept in a text file next to the settings, and the
//! dictionaries, loaded once in the background with the first text that
//! asks for spell checking (#594), not at start. Text inputs that check
//! spelling ask [`checker`] while drawing; it is `None` until the
//! dictionaries are loaded and while "Spell Checking" is off.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;

use diddy_spell::{Speller, personal};
use gpui::{App, AppContext as _, Global};

use crate::settings;

#[derive(Default)]
struct Spelling {
    speller: Option<Arc<Speller>>,
    own: Arc<BTreeSet<String>>,
    path: PathBuf,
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
    let own = std::fs::read_to_string(&path)
        .map(|text| personal::parse(&text))
        .unwrap_or_default();
    cx.set_global(Spelling {
        speller: None,
        own: Arc::new(own),
        path,
        generation: 0,
        loading: false,
    });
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
/// after a restart.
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
    let spelling = cx.global_mut::<Spelling>();
    spelling.own = Arc::new(own);
    spelling.generation += 1;
    cx.background_spawn(async move {
        if let Err(err) = diddy_core::private_file::write(&path, text) {
            tracing::warn!("saving the spelling word list failed: {err}");
        }
    })
    .detach();
    cx.refresh_windows();
}
