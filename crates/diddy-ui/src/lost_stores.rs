//! Tells when Diddy goes on without something it had stored: the file is damaged, or cannot be
//! read. The settings have a notice of their own, which can also try again.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use diddy_core::private_file::{self, Unusable};
use gpui::{App, Global};

#[derive(Debug, Default)]
struct LostStores {
    /// The ones to tell, the oldest first.
    waiting: Vec<Unusable>,
    /// A store may be read many times: each is told once.
    told: HashSet<PathBuf>,
}

impl Global for LostStores {}

impl LostStores {
    /// Whether there is something new to tell.
    fn add(&mut self, store: Unusable) -> bool {
        let new = self.told.insert(store.path.clone());
        if new {
            self.waiting.push(store);
        }
        new
    }

    fn text(&self) -> Option<String> {
        self.waiting.first().map(text)
    }

    fn dismiss(&mut self) {
        if !self.waiting.is_empty() {
            self.waiting.remove(0);
        }
    }
}

pub(crate) fn init(cx: &mut App) {
    cx.set_global(LostStores::default());
    let stores = private_file::unusable_stores();
    cx.spawn(async move |cx| {
        while let Ok(store) = stores.recv().await {
            cx.update(|cx| {
                if cx.global_mut::<LostStores>().add(store) {
                    cx.refresh_windows();
                }
            });
        }
    })
    .detach();
}

/// What to tell now.
pub(crate) fn notice(cx: &App) -> Option<String> {
    cx.try_global::<LostStores>()?.text()
}

/// The user has read [`notice`]: on to the next one.
pub(crate) fn dismiss(cx: &mut App) {
    cx.global_mut::<LostStores>().dismiss();
    cx.refresh_windows();
}

fn text(store: &Unusable) -> String {
    let Some(kept) = &store.kept else {
        return diddy_i18n::t!(
            "Diddy cannot read {{path}} and goes on without it. The file stays as it is.",
            path = store.path.display()
        );
    };
    let path = kept.display();
    let name = store.path.file_name().unwrap_or_default();
    if name == "drafts.json" {
        diddy_i18n::t!(
            "Your drafts are damaged and cannot be shown. Diddy kept a copy as {{path}}.",
            path = path
        )
    } else if name == diddy_spell::personal::FILE_NAME {
        diddy_i18n::t!(
            "Your personal dictionary is damaged and starts empty. Diddy kept a copy as {{path}}.",
            path = path
        )
    } else if name == "accounts.json" {
        diddy_i18n::t!(
            "The list of your accounts is damaged, so some of them are missing. Diddy kept a copy as {{path}}.",
            path = path
        )
    } else if name == "emoji-recents.json" {
        diddy_i18n::t!(
            "The list of your recent emoji is damaged and starts empty. Diddy kept a copy as {{path}}.",
            path = path
        )
    } else {
        other(&store.path, kept)
    }
}

/// For a store that has no words of its own here.
fn other(path: &Path, kept: &Path) -> String {
    diddy_i18n::t!(
        "{{file}} is damaged, so Diddy goes on without it. A copy is kept as {{path}}.",
        file = path.display(),
        path = kept.display()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn damaged(name: &str) -> Unusable {
        Unusable {
            path: name.into(),
            kept: Some(format!("{name}.unreadable").into()),
        }
    }

    #[test]
    fn each_store_is_told_once() {
        let mut lost = LostStores::default();
        assert_eq!(lost.text(), None);
        assert!(lost.add(damaged("drafts.json")));
        assert!(lost.add(damaged("accounts.json")));
        assert!(!lost.add(damaged("drafts.json")));
        let first = lost.text().unwrap();
        assert!(first.contains("drafts.json.unreadable"), "{first}");
        lost.dismiss();
        assert!(
            lost.text()
                .is_some_and(|text| text.contains("accounts.json.unreadable"))
        );
        // Read again after the user closed the notice.
        assert!(!lost.add(damaged("accounts.json")));
        lost.dismiss();
        assert_eq!(lost.text(), None);
        lost.dismiss();
    }

    #[test]
    fn the_notice_names_the_file_to_look_at() {
        for name in [
            "drafts.json",
            "accounts.json",
            "emoji-recents.json",
            diddy_spell::personal::FILE_NAME,
            "new.json",
        ] {
            let text = text(&damaged(name));
            assert!(text.contains(&format!("{name}.unreadable")), "{text}");
        }
        let blocked = Unusable {
            path: "drafts.json".into(),
            kept: None,
        };
        assert!(text(&blocked).contains("drafts.json"));
    }
}
