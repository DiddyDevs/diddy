//! MSC4153, Settings → Chat → "Only verified devices": to whom room keys and
//! to-device messages go, and whose are accepted. The SDK takes both when a
//! client is built.

use std::sync::atomic::{AtomicBool, Ordering};

use matrix_sdk::ClientBuilder;
use matrix_sdk_base::crypto::{CollectStrategy, DecryptionSettings, TrustRequirement};

use super::Core;

/// The setting, and the value the running client was built with.
#[derive(Default)]
pub(crate) struct MessageTrust {
    setting: AtomicBool,
    in_force: AtomicBool,
}

impl Core {
    /// Takes effect with the next client that is built.
    pub fn set_message_verified_devices_only(&self, on: bool) {
        self.inner
            .message_trust
            .setting
            .store(on, Ordering::Relaxed);
    }

    pub fn message_verified_devices_only_in_force(&self) -> bool {
        self.inner.message_trust.in_force.load(Ordering::Relaxed)
    }

    /// Every builder of a client that holds a session goes through this.
    pub(crate) fn with_sender_trust(&self, builder: ClientBuilder) -> ClientBuilder {
        let on = self.inner.message_trust.setting.load(Ordering::Relaxed);
        self.inner
            .message_trust
            .in_force
            .store(on, Ordering::Relaxed);
        let (strategy, sender_device_trust_requirement) = sender_trust(on);
        builder
            .with_room_key_recipient_strategy(strategy)
            .with_decryption_settings(DecryptionSettings {
                sender_device_trust_requirement,
            })
    }

    /// For our own to-device messages of the running client.
    pub(crate) fn to_device_strategy(&self) -> CollectStrategy {
        sender_trust(self.message_verified_devices_only_in_force()).0
    }

    /// Whether calls (and the phone companion) use verified devices only.
    pub(crate) fn calls_verified_only(&self) -> bool {
        calls_verified_only(
            self.calls().verified_devices_only(),
            self.message_verified_devices_only_in_force(),
        )
    }
}

/// Off is the SDK's own default.
pub(crate) fn sender_trust(verified_only: bool) -> (CollectStrategy, TrustRequirement) {
    if verified_only {
        (
            CollectStrategy::IdentityBasedStrategy,
            TrustRequirement::CrossSignedOrLegacy,
        )
    } else {
        (CollectStrategy::AllDevices, TrustRequirement::Untrusted)
    }
}

/// Whether calls exchange keys only with verified devices. Strict messages
/// force it: they drop call keys from unverified devices anyway.
fn calls_verified_only(calls: bool, messages: bool) -> bool {
    calls || messages
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_verified_devices_changes_both_directions() {
        assert!(matches!(
            sender_trust(true),
            (
                CollectStrategy::IdentityBasedStrategy,
                TrustRequirement::CrossSignedOrLegacy
            )
        ));
        assert!(matches!(
            sender_trust(false),
            (CollectStrategy::AllDevices, TrustRequirement::Untrusted)
        ));
    }

    #[test]
    fn strict_messages_force_strict_calls() {
        assert!(!calls_verified_only(false, false));
        assert!(calls_verified_only(true, false));
        assert!(calls_verified_only(false, true));
        assert!(calls_verified_only(true, true));
    }
}
