//! The rules for notifications in a browser: what the settings offer, what they say about it, and
//! when a hint points there once.

/// What the browser says about notifications of the page (`diddyAlertAccess` in `web/alerts.js`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    /// None here, as on plain HTTP.
    Unsupported,
    /// An iPhone or iPad gives them to a web app on the Home Screen only.
    HomeScreen,
    Ask,
    Denied,
    Allowed,
}

impl Access {
    pub fn from_page(answer: &str) -> Self {
        match answer {
            "home-screen" => Self::HomeScreen,
            "ask" => Self::Ask,
            "denied" => Self::Denied,
            "allowed" => Self::Allowed,
            _ => Self::Unsupported,
        }
    }
}

/// What the settings offer for the notifications of the browser.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Offer {
    Ask,
    Blocked,
    AddToHomeScreen,
    /// The switch for notifications while Diddy is closed.
    Push {
        on: bool,
    },
}

/// `push` is the switch of the account on screen, `None` where nothing can be pushed.
pub fn offer(access: Access, push: Option<bool>) -> Option<Offer> {
    match access {
        Access::Unsupported => None,
        Access::HomeScreen => Some(Offer::AddToHomeScreen),
        Access::Ask => Some(Offer::Ask),
        Access::Denied => Some(Offer::Blocked),
        Access::Allowed => push.map(|on| Offer::Push { on }),
    }
}

/// What the settings say under an offer.
pub fn note(offer: Offer) -> &'static str {
    match offer {
        Offer::Ask => {
            diddy_i18n::t!("Your browser asks once whether Diddy may show notifications.")
        }
        Offer::Blocked => diddy_i18n::t!(
            "Your browser blocks notifications from Diddy. Allow them in the settings of this site."
        ),
        Offer::AddToHomeScreen => diddy_i18n::t!(
            "To get notifications here, add Diddy to your Home Screen with the Share button and open it from there. You sign in once more there."
        ),
        Offer::Push { .. } => diddy_i18n::t!(
            "Your browser’s push service learns that something happened, not who wrote or what."
        ),
    }
}

/// What decides whether the hint is there.
#[derive(Clone, Copy, Debug)]
pub struct Moment {
    pub access: Access,
    /// "Desktop notifications" in the settings.
    pub enabled: bool,
    /// The hint has been answered before.
    pub answered: bool,
    /// The chats are listed, so it is clear what there is to be notified of.
    pub chats_listed: bool,
    pub dialog_open: bool,
}

/// Whether to point out that notifications can be turned on, as nobody looks for that in the
/// settings.
pub fn hints(now: Moment) -> bool {
    now.access == Access::Ask
        && now.enabled
        && !now.answered
        && now.chats_listed
        && !now.dialog_open
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_answer_of_the_browser_has_its_offer() {
        let offered = |answer| offer(Access::from_page(answer), Some(true));
        assert_eq!(offered("ask"), Some(Offer::Ask));
        assert_eq!(offered("denied"), Some(Offer::Blocked));
        assert_eq!(offered("home-screen"), Some(Offer::AddToHomeScreen));
        assert_eq!(offered("allowed"), Some(Offer::Push { on: true }));
        assert_eq!(offered("unsupported"), None);
        assert_eq!(offered("something new"), None);
    }

    #[test]
    fn without_a_gateway_there_is_no_switch_once_allowed() {
        assert_eq!(offer(Access::Allowed, None), None);
        assert_eq!(
            offer(Access::Allowed, Some(false)),
            Some(Offer::Push { on: false })
        );
        // Asking is worth it all the same: the open page notifies.
        assert_eq!(offer(Access::Ask, None), Some(Offer::Ask));
    }

    #[test]
    fn each_offer_says_something_else() {
        let notes = [
            Offer::Ask,
            Offer::Blocked,
            Offer::AddToHomeScreen,
            Offer::Push { on: false },
        ]
        .map(note);
        for (at, text) in notes.iter().enumerate() {
            assert!(!notes[at + 1..].contains(text), "{text}");
        }
    }

    #[test]
    fn the_hint_is_there_only_while_asking_is_of_use() {
        let ready = Moment {
            access: Access::Ask,
            enabled: true,
            answered: false,
            chats_listed: true,
            dialog_open: false,
        };
        assert!(hints(ready));
        for access in [
            Access::Unsupported,
            Access::HomeScreen,
            Access::Denied,
            Access::Allowed,
        ] {
            assert!(!hints(Moment { access, ..ready }), "{access:?}");
        }
        for now in [
            Moment {
                enabled: false,
                ..ready
            },
            Moment {
                answered: true,
                ..ready
            },
            Moment {
                chats_listed: false,
                ..ready
            },
            Moment {
                dialog_open: true,
                ..ready
            },
        ] {
            assert!(!hints(now), "{now:?}");
        }
    }
}
