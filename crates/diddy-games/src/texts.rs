//! The texts of the plugin's part of the call view, in the languages of the page
//! (`page/i18n.js`): English and German. Diddy draws them, so the page cannot word them.

use crate::GameKind;

/// The fixed texts.
#[derive(Debug, PartialEq, Eq)]
pub struct Texts {
    /// The button's tooltip and the panel's title.
    pub games: &'static str,
    /// On the card that stands in for the page where it opens in the browser.
    pub browser_text: &'static str,
    pub browser_button: &'static str,
    pub hide: &'static str,
}

const ENGLISH: Texts = Texts {
    games: "Games",
    browser_text: "Play in your browser.",
    browser_button: "Open games",
    hide: "Hide",
};

const GERMAN: Texts = Texts {
    games: "Spiele",
    browser_text: "Gespielt wird in deinem Browser.",
    browser_button: "Spiele öffnen",
    hide: "Ausblenden",
};

/// Whether `language`, a tag such as `de`, `de-AT` or `pt_BR`, is German.
fn german(language: &str) -> bool {
    language
        .split(['-', '_'])
        .next()
        .is_some_and(|primary| primary.eq_ignore_ascii_case("de"))
}

/// The texts for `language`; English for any that has none.
pub fn texts(language: &str) -> &'static Texts {
    if german(language) { &GERMAN } else { &ENGLISH }
}

/// The toast about a table `name` opened.
pub fn invitation(language: &str, name: &str, game: GameKind) -> String {
    // Names of games are the same in both languages.
    let game = match game {
        GameKind::Poker => "Poker",
        GameKind::LastCard => "Last Card",
        GameKind::Blackjack => "Blackjack",
        GameKind::Roulette => "Roulette",
    };
    if german(language) {
        format!("{name} hat einen {game}-Tisch eröffnet. Zum Mitspielen auf „Spiele“ klicken.")
    } else {
        format!("{name} opened a {game} table. Press Games to join.")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn german_by_the_primary_tag_and_english_otherwise() {
        for language in ["de", "de-AT", "de_CH", "DE"] {
            assert_eq!(texts(language).games, "Spiele", "{language}");
        }
        for language in ["en", "en-GB", "fr", "", "deu", "nl-DE"] {
            assert_eq!(texts(language).games, "Games", "{language}");
        }
    }

    #[test]
    fn the_invitation_names_who_and_what() {
        for kind in GameKind::ALL {
            let english = invitation("en", "Alice", kind);
            let german = invitation("de-DE", "Alice", kind);
            assert!(english.starts_with("Alice opened a "), "{english}");
            assert!(german.starts_with("Alice hat einen "), "{german}");
            assert!(german.contains("„Spiele“"));
        }
        assert_eq!(
            invitation("en", "Bo", GameKind::LastCard),
            "Bo opened a Last Card table. Press Games to join."
        );
    }

    /// What the host takes: labels of 64 bytes, a toast of 512, no control characters.
    #[test]
    fn within_the_hosts_limits() {
        for language in ["en", "de"] {
            let t = texts(language);
            for label in [t.games, t.browser_text, t.browser_button, t.hide] {
                assert!(label.len() <= 64 && !label.chars().any(char::is_control));
            }
            // The longest name the invitation takes, in the widest characters.
            let toast = invitation(language, &"𝕏".repeat(40), GameKind::Blackjack);
            assert!(toast.len() <= 512, "{}", toast.len());
        }
    }
}
