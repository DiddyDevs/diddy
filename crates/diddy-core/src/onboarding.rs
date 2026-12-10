//! What the "Welcome to Diddy" guide remembers per account, stored as
//! `onboarding.json` in the account's data directory: whether the guide was
//! finished or skipped, and the spaces whose "this server uses Diddy" prompt
//! was put off with "Not now". The previous client kept the same fields in
//! `localStorage` under `diddyOnboarding:<user>`.

use std::path::Path;

use serde::{Deserialize, Serialize};
use tracing::warn;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Onboarding {
    /// The guide was finished or skipped; it does not show again by itself.
    pub done: bool,
    /// Spaces (or rooms outside any space) whose prompt was dismissed.
    pub dismissed_spaces: Vec<String>,
}

impl Onboarding {
    /// Never fails: a broken file only means the guide shows once more,
    /// which the previous client also accepted.
    pub fn decode(raw: &str) -> Self {
        serde_json::from_str(raw).unwrap_or_else(|err| {
            warn!("ignoring a broken onboarding.json: {err}");
            Self::default()
        })
    }

    pub fn encode(&self) -> String {
        // Two plain fields cannot fail to serialise.
        serde_json::to_string_pretty(self).unwrap_or_default()
    }

    /// Reads the file; a missing one means a new account.
    pub fn load(path: &Path) -> Self {
        match std::fs::read_to_string(path) {
            Ok(raw) => Self::decode(&raw),
            Err(err) => {
                if err.kind() != std::io::ErrorKind::NotFound {
                    warn!("failed to read {}: {err}", path.display());
                }
                Self::default()
            }
        }
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(path, self.encode())
    }

    /// "Skip", "Finish" or closing the guide.
    pub fn finish(&mut self) {
        self.done = true;
    }

    /// Remembers "Not now" for these spaces, keeping each key once.
    pub fn dismiss(&mut self, keys: impl IntoIterator<Item = String>) {
        for key in keys {
            if !self.dismissed_spaces.contains(&key) {
                self.dismissed_spaces.push(key);
            }
        }
    }

    /// Shows the guide again, as the profile settings allow.
    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_account_sees_the_guide() {
        assert!(!Onboarding::default().done);
        assert_eq!(Onboarding::decode("not json"), Onboarding::default());
        assert_eq!(Onboarding::decode("{}"), Onboarding::default());
    }

    #[test]
    fn round_trips_and_ignores_unknown_fields() {
        let mut state = Onboarding::default();
        state.finish();
        state.dismiss(["!space:a".to_owned(), "!space:a".to_owned(), "!b:a".into()]);
        assert_eq!(state.dismissed_spaces, ["!space:a", "!b:a"]);
        assert_eq!(Onboarding::decode(&state.encode()), state);
        let old = r#"{"done": true, "dismissed_spaces": ["!x:y"], "extra": 1}"#;
        assert!(Onboarding::decode(old).done);
    }

    #[test]
    fn reset_shows_the_guide_again() {
        let mut state = Onboarding {
            done: true,
            dismissed_spaces: vec!["!x:y".into()],
        };
        state.reset();
        assert_eq!(state, Onboarding::default());
    }

    #[test]
    fn load_and_save_use_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("account").join("onboarding.json");
        assert_eq!(Onboarding::load(&path), Onboarding::default());
        let state = Onboarding {
            done: true,
            dismissed_spaces: Vec::new(),
        };
        state.save(&path).unwrap();
        assert_eq!(Onboarding::load(&path), state);
    }
}
