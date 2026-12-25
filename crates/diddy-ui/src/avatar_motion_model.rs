use diddy_core::{CallSessionView, CallStatus};

/// A place that shows profile pictures, with the id the settings store.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AvatarPlace {
    /// The big picture on a profile card.
    ProfileCard,
    /// Senders in the timeline, threads and search. On a phone also the list of
    /// chats and the bar over one.
    Chat,
    /// The member list and "seen by".
    MemberList,
    /// Your own picture at the bottom of the room list, on a phone in the bar of
    /// the tabs, on the tab "You" and in the settings.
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

/// Whether pictures in `place` wait for their owner to speak. On a phone, as in
/// the first Diddy for iPhone, only those of a call do: that is where one sees
/// who speaks, and the setting is on from the start.
pub fn waits_for_voice(place: AvatarPlace, only_while_speaking: bool, phone: bool) -> bool {
    only_while_speaking && (!phone || place == AvatarPlace::Calls)
}

/// Whether a picture in `place` moves: the place is switched on, and if it
/// [`waits_for_voice`] its owner is speaking.
pub fn animates(
    place: AvatarPlace,
    places: &[String],
    waits_for_voice: bool,
    speaking: bool,
) -> bool {
    places.iter().any(|id| id == place.id()) && (!waits_for_voice || speaking)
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

    #[test]
    fn on_a_phone_only_the_pictures_of_a_call_wait_for_a_voice() {
        let places = ANIMATED_AVATAR_PLACES.map(str::to_owned);
        for place in ALL {
            // As it is after the installation, with nobody speaking.
            let moves = |phone| {
                let waits = waits_for_voice(place, true, phone);
                animates(place, &places, waits, false)
            };
            assert!(!moves(false), "{place:?}");
            assert_eq!(moves(true), place != AvatarPlace::Calls, "{place:?}");
            assert!(!waits_for_voice(place, false, true));
        }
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
            reaction: None,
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
            direct: false,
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
