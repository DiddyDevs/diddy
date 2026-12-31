//! Refresh callbacks can arrive during an outage, after recovery or after logout.
use diddy_spec::{Model, Rule, check};

use super::tests::{MemoryKeychain, UnavailableKeychain, sample_oauth};
use super::*;

struct Refresh {
    in_keychain: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Action {
    RefreshOnline,
    RefreshOffline,
    Logout,
}

impl Model for Refresh {
    type State = Vec<Action>;
    type Action = Action;

    fn start(&self) -> Self::State {
        Vec::new()
    }

    fn actions(&self, history: &Self::State) -> Vec<Action> {
        [
            Action::RefreshOnline,
            Action::RefreshOffline,
            Action::Logout,
        ]
        .into_iter()
        .filter(|action| !history.contains(action))
        .collect()
    }

    fn must_happen(&self, _: &Action) -> bool {
        false
    }

    fn apply(&self, history: &mut Self::State, action: &Action) {
        history.push(*action);
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![Rule::always(
            "refresh preserves the credential store until logout",
            "□ (store = (logged_out ? absent : initial) ∧ (error ⇔ active ∧ initial = keychain ∧ offline_refresh))",
            |model: &Self, history: &Vec<Action>| {
                let dir = tempfile::tempdir().unwrap();
                let path = dir.path().join("session.json");
                let stored = sample_oauth(dir.path());
                let keychain = MemoryKeychain::default();
                let offline = &UnavailableKeychain;
                let initial: &dyn Keychain = if model.in_keychain {
                    &keychain
                } else {
                    offline
                };
                save_with(initial, &path, &stored).unwrap();
                let mut expected = Some(model.in_keychain);
                for &action in history {
                    if action == Action::Logout {
                        remove_with(&keychain, &path).unwrap();
                        expected = None;
                    } else {
                        let outage = action == Action::RefreshOffline;
                        let backend: &dyn Keychain = if outage { offline } else { &keychain };
                        let tokens = stored.session.tokens().clone();
                        let result = save_refreshed_with(backend, &path, &stored, tokens);
                        if result.is_err() != (outage && expected == Some(true)) {
                            return false;
                        }
                    }
                    if read_file(&path)
                        .unwrap()
                        .map(|file| file.secrets_in_keychain)
                        != expected
                    {
                        return false;
                    }
                }
                true
            },
        )]
    }
}

#[test]
fn refresh_and_logout_in_every_order() {
    for in_keychain in [true, false] {
        check(&Refresh { in_keychain });
    }
}
