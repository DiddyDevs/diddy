#[cfg(target_family = "wasm")]
use crate::browser_storage as store;
#[cfg(not(target_family = "wasm"))]
use std::fs as store;
use std::path::Path;
use std::sync::Mutex;

static ONBOARDING_FILE: Mutex<()> = Mutex::new(());

use serde::{Deserialize, Serialize};
use tracing::warn;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Onboarding {
    /// The guide was finished or skipped; it does not show again by itself.
    pub done: bool,
    /// The home page reminder was dismissed on this device.
    pub recovery_later: bool,
}

impl Onboarding {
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
        let _guard = ONBOARDING_FILE
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        Self::read(path)
    }

    fn read(path: &Path) -> Self {
        match store::read_to_string(path) {
            Ok(raw) => Self::decode(&raw),
            Err(err) => {
                if err.kind() != std::io::ErrorKind::NotFound {
                    warn!("failed to read {}: {err}", path.display());
                }
                Self::default()
            }
        }
    }

    /// The guide and home page can both save before either write completes.
    pub(crate) fn edit(path: &Path, change: impl FnOnce(&mut Self)) -> std::io::Result<()> {
        let _guard = ONBOARDING_FILE
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        let mut state = Self::read(path);
        change(&mut state);
        crate::private_file::write(path, state.encode())
    }

    /// "Skip", "Finish" or closing the guide.
    pub fn finish(&mut self) {
        self.done = true;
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
        assert!(!loaded.recovery_later);
        assert!(!loaded.encode().contains("dismissed_spaces"));
    }

    #[test]
    fn guide_and_card_edits_survive_in_either_order() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("account").join("onboarding.json");
        assert_eq!(Onboarding::load(&path), Onboarding::default());
        let dismiss = |state: &mut Onboarding| state.recovery_later = true;
        Onboarding::edit(&path, dismiss).unwrap();
        Onboarding::edit(&path, Onboarding::finish).unwrap();
        let other = dir.path().join("other").join("onboarding.json");
        Onboarding::edit(&other, Onboarding::finish).unwrap();
        assert!(!Onboarding::load(&other).recovery_later);
        Onboarding::edit(&other, dismiss).unwrap();
        for file in [path, other] {
            let state = Onboarding::load(&file);
            assert!(state.done && state.recovery_later);
        }
    }
}
