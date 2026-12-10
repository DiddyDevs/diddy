//! User presence presets and their Matrix representation.
//!
//! Matrix has no DND preset. Diddy publishes DND as `unavailable` and keeps a
//! marker in `app.diddy.presence`; status messages remain ordinary Matrix text.

use matrix_sdk::ruma::presence::PresenceState as MatrixPresence;
use serde::{Deserialize, Serialize};

/// A local preset for the current user's availability.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Presence {
    #[default]
    Online,
    /// Matrix's `unavailable` state, used when the user has gone idle.
    Idle,
    /// Matrix's `unavailable` state plus Diddy's account-data marker.
    DoNotDisturb,
    /// Matrix's `offline` state.
    Invisible,
}

impl Presence {
    /// Convert a Diddy preset into the state supported by Matrix.
    pub fn to_matrix(self) -> MatrixPresence {
        match self {
            Self::Online => MatrixPresence::Online,
            Self::Idle | Self::DoNotDisturb => MatrixPresence::Unavailable,
            Self::Invisible => MatrixPresence::Offline,
        }
    }

    /// Convert Matrix state, preserving DND when Diddy's marker is available.
    pub fn from_matrix(state: MatrixPresence, is_dnd: bool) -> Self {
        match state {
            MatrixPresence::Online => Self::Online,
            MatrixPresence::Unavailable if is_dnd => Self::DoNotDisturb,
            MatrixPresence::Unavailable => Self::Idle,
            MatrixPresence::Offline => Self::Invisible,
            _ => Self::Idle,
        }
    }

    pub fn is_dnd(self) -> bool {
        self == Self::DoNotDisturb
    }
}

/// Persistable user choice. Automatic idle is intentionally not persisted.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PresenceSettings {
    pub presence: Presence,
    pub status_message: Option<String>,
}

impl PresenceSettings {
    /// Apply automatic idle without replacing the user's selected preset.
    pub fn effective_presence(&self, idle: bool) -> Presence {
        if idle && self.presence == Presence::Online {
            Presence::Idle
        } else {
            self.presence
        }
    }

    pub fn encode(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string(self)
    }

    pub fn decode(value: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_matrix_states_and_round_trips_dnd_marker() {
        assert_eq!(Presence::Online.to_matrix(), MatrixPresence::Online);
        assert_eq!(Presence::Idle.to_matrix(), MatrixPresence::Unavailable);
        assert_eq!(
            Presence::DoNotDisturb.to_matrix(),
            MatrixPresence::Unavailable
        );
        assert_eq!(Presence::Invisible.to_matrix(), MatrixPresence::Offline);
        assert_eq!(
            Presence::from_matrix(MatrixPresence::Unavailable, true),
            Presence::DoNotDisturb
        );
        assert_eq!(
            Presence::from_matrix(MatrixPresence::Unavailable, false),
            Presence::Idle
        );
    }

    #[test]
    fn idle_does_not_override_dnd_or_invisible() {
        for presence in [Presence::DoNotDisturb, Presence::Invisible] {
            let settings = PresenceSettings {
                presence,
                status_message: None,
            };
            assert_eq!(settings.effective_presence(true), presence);
        }
        assert_eq!(
            PresenceSettings::default().effective_presence(true),
            Presence::Idle
        );
    }

    #[test]
    fn returning_from_idle_keeps_the_chosen_preset() {
        for presence in [
            Presence::Online,
            Presence::Idle,
            Presence::DoNotDisturb,
            Presence::Invisible,
        ] {
            let settings = PresenceSettings {
                presence,
                status_message: None,
            };
            assert_eq!(settings.effective_presence(false), presence);
        }
    }

    #[test]
    fn settings_persist_round_trip() {
        let settings = PresenceSettings {
            presence: Presence::DoNotDisturb,
            status_message: Some("Heads down".into()),
        };
        assert_eq!(
            PresenceSettings::decode(&settings.encode().unwrap()).unwrap(),
            settings
        );
    }
}
