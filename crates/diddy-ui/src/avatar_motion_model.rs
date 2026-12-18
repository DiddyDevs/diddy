//! Where animated profile pictures move (Settings → Appearance → Animated
//! profile pictures), as the previous client's `state/avatarPrefs.ts` and
//! `components/user-avatar/UserAvatar.tsx` decide it: a GIF or animated
//! WebP avatar moves in the places switched on, and with "Only while
//! speaking" only while its owner speaks in the call you are in. Elsewhere
//! the server's still thumbnail is shown.

use diddy_core::{CallSessionView, CallStatus};

/// A place that shows profile pictures, with the id the settings store.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AvatarPlace {
    /// The big picture on a profile card.
    ProfileCard,
    /// Senders in the timeline, threads and search.
    Chat,
    /// The member list and "seen by".
    MemberList,
    /// Your own picture at the bottom of the room list.
    Account,
    /// People in a call: the call's tiles and the rows under its room.
    Calls,
}

impl AvatarPlace {
    /// The id in `Settings::animated_avatars`
    /// (`diddy_core::settings::ANIMATED_AVATAR_PLACES`).
    pub fn id(self) -> &'static str {
        match self {
            Self::ProfileCard => "profile-card",
            Self::Chat => "chat",
            Self::MemberList => "member-list",
            Self::Account => "account",
            Self::Calls => "calls",
        }
    }
}

/// Whether a picture in `place` moves: the place is switched on, and with
/// "Only while speaking" its owner is speaking.
pub fn animates(
    place: AvatarPlace,
    places: &[String],
    only_while_speaking: bool,
    speaking: bool,
) -> bool {
    places.iter().any(|id| id == place.id()) && (!only_while_speaking || speaking)
}

/// Whether `user_id` speaks in the call we are in, on any of their devices.
pub fn is_speaking(session: Option<&CallSessionView>, user_id: &str) -> bool {
    session.is_some_and(|session| {
        !matches!(session.status, CallStatus::Ended(_))
            && session
                .participants
                .iter()
                .any(|participant| participant.user_id == user_id && participant.speaking)
    })
}

#[cfg(test)]
mod tests {
    use diddy_core::CallParticipant;
    use diddy_core::settings::ANIMATED_AVATAR_PLACES;

    use super::*;

    const ALL: [AvatarPlace; 5] = [
        AvatarPlace::ProfileCard,
        AvatarPlace::Chat,
        AvatarPlace::MemberList,
        AvatarPlace::Account,
        AvatarPlace::Calls,
    ];

    #[test]
    fn the_places_are_the_settings_ids() {
        assert_eq!(ALL.map(AvatarPlace::id), ANIMATED_AVATAR_PLACES);
    }

    #[test]
    fn pictures_move_in_the_chosen_places_and_maybe_only_while_speaking() {
        let places = vec!["chat".to_owned(), "calls".to_owned()];
        assert!(animates(AvatarPlace::Chat, &places, false, false));
        assert!(!animates(AvatarPlace::MemberList, &places, false, true));
        // "Only while speaking" holds them still everywhere until they speak.
        assert!(!animates(AvatarPlace::Chat, &places, true, false));
        assert!(animates(AvatarPlace::Calls, &places, true, true));
        assert!(!animates(AvatarPlace::Calls, &[], false, true));
    }

    fn participant(user_id: &str, speaking: bool) -> CallParticipant {
        CallParticipant {
            member_id: format!("{user_id}:dev"),
            user_id: user_id.into(),
            device_id: None,
            is_local: false,
            connected: true,
            speaking,
            mic_muted: false,
            camera_on: false,
            screen_sharing: false,
            hand_raised: false,
            key_problem: None,
        }
    }

    fn session(status: CallStatus, participants: Vec<CallParticipant>) -> CallSessionView {
        CallSessionView {
            room_id: "!room:x".into(),
            status,
            muted: false,
            deafened: false,
            camera_on: false,
            screen_sharing: false,
            system_sound: Default::default(),
            watching: Default::default(),
            encrypted: true,
            participants,
            video: Vec::new(),
            notice: None,
            mic_problem: None,
            missing_keys: 0,
            unverified_device: false,
            ping_ms: None,
        }
    }

    #[test]
    fn speaking_is_read_from_the_call_we_are_in() {
        assert!(!is_speaking(None, "@a:x"));
        let call = session(
            CallStatus::Connected,
            vec![
                participant("@a:x", false),
                participant("@a:x", true),
                participant("@b:x", false),
            ],
        );
        // One of two devices speaking is enough.
        assert!(is_speaking(Some(&call), "@a:x"));
        assert!(!is_speaking(Some(&call), "@b:x"));
        assert!(!is_speaking(Some(&call), "@c:x"));
    }
}
