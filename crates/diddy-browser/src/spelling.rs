//! No spell checking in the browser yet: the dictionaries would have to be
//! fetched. The shared text field asks here and gets nothing.

use std::collections::BTreeSet;
use std::sync::Arc;

use gpui::App;

#[derive(Clone)]
pub struct Checker {
    pub speller: Arc<diddy_spell::Speller>,
    pub own: Arc<BTreeSet<String>>,
    pub generation: u64,
}

pub fn ensure_dictionaries(_: &mut App) {}

pub fn checker(_: &App) -> Option<Checker> {
    None
}

pub fn add_word(_: &str, _: &mut App) {}
