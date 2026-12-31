//! What the settings say about who can see the Diddy profile.

use diddy_core::profile::sharing::{Audience, ProfileSharing, Shared};
use diddy_i18n::{t, t_mark};

/// The choices, in the order of the settings.
pub const AUDIENCES: [(Audience, &str); 3] = [
    (Audience::Everyone, t_mark!("Everyone")),
    (Audience::Contacts, t_mark!("Contacts")),
    (Audience::Nobody, t_mark!("Nobody")),
];

/// The choice to mark: the one being saved, else the one in force. `None`
/// while the server has not said.
pub fn marked(sharing: Option<ProfileSharing>, saving: Option<Audience>) -> Option<usize> {
    let audience = saving.or(sharing.map(|sharing| sharing.audience))?;
    AUDIENCES.iter().position(|(choice, _)| *choice == audience)
}

/// What is set now.
pub fn value(sharing: Option<ProfileSharing>) -> &'static str {
    match sharing {
        None => t!("Loading…"),
        Some(sharing) if !sharing.supported => t!("Not supported by your homeserver"),
        Some(sharing) => match sharing.audience {
            Audience::Everyone => t!("Everyone"),
            Audience::Contacts => t!("Contacts"),
            Audience::Nobody => t!("Nobody"),
        },
    }
}

/// Under the preview of the own card: who sees it.
pub fn who_sees_it(sharing: ProfileSharing) -> &'static str {
    match (sharing.audience, sharing.supported) {
        (Audience::Nobody, _) => {
            t!("Only you see this card. Others see your display name and picture.")
        }
        (Audience::Everyone, true) => {
            t!("Everyone who uses Diddy can see your profile card, name colour and badges.")
        }
        (Audience::Contacts, true) => {
            t!(
                "People you have a direct chat with can see your profile card, name colour and badges."
            )
        }
        (_, false) => t!(
            "Your homeserver does not support Diddy profiles, so others see only your display name and picture."
        ),
    }
}

/// What to say after saving, if others do not see it.
pub fn saved_notice(shared: Shared) -> Option<&'static str> {
    match shared {
        Shared::Everyone | Shared::Contacts => None,
        Shared::Nobody => Some(t!(
            "Saved to your account. You share your Diddy profile with nobody."
        )),
        Shared::Unsupported => Some(t!(
            "Saved to your account. Others cannot see it, as your homeserver does not support Diddy profiles."
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn sharing(audience: Audience, supported: bool) -> ProfileSharing {
        ProfileSharing {
            audience,
            supported,
        }
    }

    #[test]
    fn the_marked_choice_follows_a_click_at_once() {
        let everyone = Some(sharing(Audience::Everyone, true));
        assert_eq!(marked(None, None), None);
        assert_eq!(marked(everyone, None), Some(0));
        assert_eq!(marked(everyone, Some(Audience::Nobody)), Some(2));
    }

    #[test]
    fn a_server_without_profile_fields_is_named() {
        assert_eq!(value(Some(sharing(Audience::Everyone, true))), "Everyone");
        assert_eq!(value(Some(sharing(Audience::Nobody, true))), "Nobody");
        let unsupported = sharing(Audience::Everyone, false);
        assert!(value(Some(unsupported)).contains("homeserver"));
        assert!(who_sees_it(unsupported).contains("homeserver"));
        // Then it does not matter what the server can.
        assert!(who_sees_it(sharing(Audience::Nobody, false)).starts_with("Only you"));
    }

    #[test]
    fn saving_only_says_something_when_others_do_not_see_it() {
        assert_eq!(saved_notice(Shared::Everyone), None);
        assert!(saved_notice(Shared::Nobody).is_some());
        assert!(saved_notice(Shared::Unsupported).is_some());
    }
}
