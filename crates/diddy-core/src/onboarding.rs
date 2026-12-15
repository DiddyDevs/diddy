//! What the "Welcome to Diddy" guide remembers per account, stored as
//! `onboarding.json` in the account's data directory: whether the guide was
//! finished or skipped. The previous client kept the same fields in
//! `localStorage` under `diddyOnboarding:<user>`. Older files also list the
//! spaces whose "this server uses Diddy" prompt was put off; that prompt is
//! gone (Diddy joins the room by itself), and the list is ignored when a file
//! is read and dropped when it is written again.

use std::path::Path;

use serde::{Deserialize, Serialize};
use tracing::warn;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Onboarding {
    /// The guide was finished or skipped; it does not show again by itself.
    pub done: bool,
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
        // A plain field cannot fail to serialise.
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
        crate::private_file::write(path, self.encode())
    }

    /// "Skip", "Finish" or closing the guide.
    pub fn finish(&mut self) {
        self.done = true;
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
        assert_eq!(Onboarding::decode(&state.encode()), state);
        // Files from before the prompt went away still load; the list is dropped.
        let old = r#"{"done": true, "dismissed_spaces": ["!x:y"], "extra": 1}"#;
        let loaded = Onboarding::decode(old);
        assert!(loaded.done);
        assert!(!loaded.encode().contains("dismissed_spaces"));
    }

    #[test]
    fn reset_shows_the_guide_again() {
        let mut state = Onboarding { done: true };
        state.reset();
        assert_eq!(state, Onboarding::default());
    }

    #[test]
    fn load_and_save_use_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("account").join("onboarding.json");
        assert_eq!(Onboarding::load(&path), Onboarding::default());
        let state = Onboarding { done: true };
        state.save(&path).unwrap();
        assert_eq!(Onboarding::load(&path), state);
    }
}
