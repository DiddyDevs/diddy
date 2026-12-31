//! The rules for the notifications of a phone: when the system asks for them, what makes a sound
//! where, and what the settings say.

use diddy_audio::AppSound;
use diddy_core::settings::Settings;

/// What the user told the system.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Access {
    /// The system has not answered yet.
    #[default]
    Unknown,
    NotAsked,
    Allowed,
    Denied,
}

/// What the user has in front of them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Moment {
    pub signed_in: bool,
    /// The chats are listed, so it is clear what there is to be notified of.
    pub chats_listed: bool,
    pub in_front: bool,
}

/// Whether the system can ask for permission once the chats are visible.
/// The caller checks whether another dialog is open.
pub fn asks_now(access: Access, show_notifications: bool, moment: Moment) -> bool {
    access == Access::NotAsked
        && show_notifications
        && moment.signed_in
        && moment.chats_listed
        && moment.in_front
}

/// A single task owns both the delay and the system question.
#[derive(Clone, Debug, Default)]
pub(super) struct Prompt {
    pub access: Access,
    pub pending: bool,
}

impl Prompt {
    pub fn consider(&mut self, access: Access, enabled: bool, now: Moment) -> bool {
        self.access = access;
        let start = !self.pending && asks_now(access, enabled, now);
        self.pending |= start;
        start
    }

    pub fn after_delay(&mut self, enabled: bool, now: Moment) -> bool {
        self.pending = asks_now(self.access, enabled, now);
        self.pending
    }
}

#[cfg(test)]
mod spec;

/// Whether the app plays its own sounds for what arrives. In the background of a phone the
/// notification has the sound, and without notifications it stays quiet there.
pub fn app_sounds(phone: bool, in_front: bool) -> bool {
    !phone || in_front
}

/// The sounds that notifications can have.
pub const SOUNDS: [AppSound; 5] = [
    AppSound::Message,
    AppSound::Mention,
    AppSound::Invitation,
    AppSound::Notification,
    AppSound::CallRinging,
];

/// iOS caches sounds by filename. Even a replacement with the same source name
/// needs a fresh URL when the rendered audio changes.
pub fn sound_file(sound: AppSound, wav: &[u8]) -> String {
    use std::hash::{DefaultHasher, Hasher as _};
    let mut hash = DefaultHasher::new();
    hash.write(wav);
    format!("diddy-{}-{:016x}.wav", sound.id(), hash.finish())
}

/// The number on the app's icon.
pub fn badge(settings: &Settings, unread: u64) -> u64 {
    if settings.show_notifications {
        unread
    } else {
        0
    }
}

/// Whether Diddy keeps running in the background.
pub fn stays_connected(settings: &Settings, access: Access, signed_in: bool) -> bool {
    signed_in
        && settings.show_notifications
        && settings.stay_connected
        // Nobody would hear of what arrives.
        && access != Access::Denied
}

/// What the group in the settings says under its rows.
pub fn footer(settings: &Settings, access: Access) -> &'static str {
    if !settings.show_notifications || access == Access::Denied {
        diddy_i18n::t!("Without notifications you only see what is new when you open Diddy.")
    } else if settings.stay_connected {
        diddy_i18n::t!(
            "Messages and calls reach you while you use other apps or the screen is off. Diddy keeps running for that, which uses more battery. After a restart of the phone, or once you swipe Diddy away, nothing arrives until you open it again."
        )
    } else {
        diddy_i18n::t!(
            "The system pauses Diddy soon after you leave it. It then only looks for messages now and then, and calls do not reach you."
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const READY: Moment = Moment {
        signed_in: true,
        chats_listed: true,
        in_front: true,
    };

    #[test]
    fn foreground_retries_a_cancelled_delay_with_unchanged_access() {
        let mut prompt = Prompt::default();
        assert!(prompt.consider(Access::NotAsked, true, READY));
        assert!(!prompt.after_delay(
            true,
            Moment {
                in_front: false,
                ..READY
            }
        ));
        assert!(prompt.consider(Access::NotAsked, true, READY));
    }

    #[test]
    fn repeated_activation_keeps_the_original_prompt_pending() {
        let mut prompt = Prompt::default();
        assert!(prompt.consider(Access::NotAsked, true, READY));
        for _ in 0..2 {
            assert!(!prompt.consider(Access::NotAsked, true, READY));
            assert!(prompt.pending);
        }
        assert!(prompt.after_delay(true, READY));
        assert!(!prompt.consider(Access::NotAsked, true, READY));
    }

    #[test]
    fn the_system_asks_once_the_chats_are_there_and_nothing_is_in_the_way() {
        assert!(asks_now(Access::NotAsked, true, READY));
        for access in [Access::Unknown, Access::Allowed, Access::Denied] {
            assert!(!asks_now(access, true, READY), "{access:?}");
        }
        assert!(!asks_now(Access::NotAsked, false, READY));
        for moment in [
            Moment {
                signed_in: false,
                ..READY
            },
            Moment {
                chats_listed: false,
                ..READY
            },
            Moment {
                in_front: false,
                ..READY
            },
        ] {
            assert!(!asks_now(Access::NotAsked, true, moment), "{moment:?}");
        }
    }

    #[test]
    fn only_a_phone_in_the_pocket_leaves_the_sound_to_the_notification() {
        assert!(app_sounds(false, false));
        assert!(app_sounds(true, true));
        assert!(!app_sounds(true, false));
    }

    #[test]
    fn another_sound_has_another_file() {
        let file = sound_file(AppSound::Message, b"first");
        assert_eq!(file, sound_file(AppSound::Message, b"first"));
        assert_ne!(file, sound_file(AppSound::Message, b"second"));
        assert_ne!(file, sound_file(AppSound::Mention, b"first"));
    }

    #[test]
    fn staying_connected_is_on_until_something_makes_it_useless() {
        let settings = Settings::default();
        assert!(stays_connected(&settings, Access::Allowed, true));
        // The question may still be open when the app goes to the background.
        assert!(stays_connected(&settings, Access::NotAsked, true));
        assert!(!stays_connected(&settings, Access::Denied, true));
        assert!(!stays_connected(&settings, Access::Allowed, false));
        for change in [
            |s: &mut Settings| s.show_notifications = false,
            |s: &mut Settings| s.stay_connected = false,
        ] {
            let mut settings = Settings::default();
            change(&mut settings);
            assert!(!stays_connected(&settings, Access::Allowed, true));
        }
    }

    #[test]
    fn the_settings_say_what_it_costs_and_cannot_do() {
        let mut settings = Settings::default();
        let on = footer(&settings, Access::Allowed);
        assert!(on.contains("battery") && on.contains("restart") && on.contains("swipe"));
        settings.stay_connected = false;
        assert!(footer(&settings, Access::Allowed).contains("now and then"));
        assert!(footer(&settings, Access::Denied).starts_with("Without notifications"));
    }

    #[test]
    fn without_notifications_the_icon_has_no_number() {
        let mut settings = Settings::default();
        assert_eq!(badge(&settings, 3), 3);
        settings.show_notifications = false;
        assert_eq!(badge(&settings, 3), 0);
    }
}
