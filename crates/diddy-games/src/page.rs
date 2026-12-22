//! The page of the Games plugin (`set-page`): the lobby and the four games, from the plain files
//! in `page/`, without a build step. `page/index.html` names them; [`document`] puts their
//! content in, as the page may load nothing but `diddy.js`. The contract between the lobby and
//! the games is at the top of `page/shell.js`; `page/dev.html` shows the page with made-up
//! snapshots.

const INDEX: &str = include_str!("page/index.html");

macro_rules! files {
    ($($name:literal),+ $(,)?) => {
        [$(($name, include_str!(concat!("page/", $name)))),+]
    };
}

const STYLES: [(&str, &str); 5] = files![
    "base.css",
    "poker.css",
    "last_card.css",
    "blackjack.css",
    "roulette.css",
];

const SCRIPTS: [(&str, &str); 8] = files![
    "i18n.js",
    "shell.js",
    "cards.js",
    "chips.js",
    "poker.js",
    "last_card.js",
    "blackjack.js",
    "roulette.js",
];

/// The whole page, for `set-page`.
pub fn document() -> String {
    let mut page = INDEX.to_owned();
    for (name, css) in STYLES {
        let tag = format!("<link rel=\"stylesheet\" href=\"{name}\">");
        page = page.replace(&tag, &format!("<style>\n{css}</style>"));
    }
    for (name, script) in SCRIPTS {
        let tag = format!("<script src=\"{name}\"></script>");
        page = page.replace(&tag, &format!("<script>\n{script}</script>"));
    }
    page
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use super::*;
    use crate::{Ctx, GameKind, PlayerId, Refusal};

    /// `set-page` takes no more.
    const MAX_PAGE: usize = 512 * 1024;
    const DEV: &str = include_str!("page/dev.html");
    const BEGIN: &str = "/*messages*/";
    const END: &str = "/*end messages*/";

    type Messages = BTreeMap<String, BTreeMap<String, [String; 2]>>;

    fn script(name: &str) -> &'static str {
        SCRIPTS
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, text)| *text)
            .expect("a script")
    }

    /// The tables of all files by namespace, as `I18n.add` gets them.
    fn messages() -> Messages {
        let mut all = Messages::new();
        for (name, text) in SCRIPTS {
            let calls = text.matches("I18n.add(\"").count();
            assert_eq!(
                calls,
                text.matches(BEGIN).count(),
                "{name}: unreadable table"
            );
            for call in text.split("I18n.add(\"").skip(1) {
                let (namespace, rest) = call.split_once("\", ").expect("namespace");
                let table = rest
                    .strip_prefix(BEGIN)
                    .and_then(|rest| rest.split_once(END))
                    .expect("markers")
                    .0;
                let table: BTreeMap<String, [String; 2]> = serde_json::from_str(table)
                    .unwrap_or_else(|e| panic!("{name}, {namespace}: {e}"));
                all.entry(namespace.to_owned()).or_default().extend(table);
            }
        }
        all
    }

    fn placeholders(text: &str) -> BTreeSet<&str> {
        text.split('{')
            .skip(1)
            .filter_map(|part| part.split_once('}').map(|(name, _)| name))
            .collect()
    }

    #[test]
    fn one_document_within_the_limit() {
        let page = document();
        assert!(page.len() < MAX_PAGE, "{} bytes", page.len());
        assert!(!page.contains("<link"), "a stylesheet was not put in");
        assert_eq!(page.matches("<script src=").count(), 1);
        assert!(page.contains("<script src=\"diddy.js\"></script>"));
        for (name, text) in STYLES.iter().chain(&SCRIPTS) {
            assert!(page.contains(text), "{name} is missing");
        }
        assert_eq!(page.matches("<script>").count(), SCRIPTS.len() + 1);
        assert_eq!(page.matches("</script>").count(), SCRIPTS.len() + 2);
    }

    #[test]
    fn no_file_ends_its_own_element() {
        for (name, text) in SCRIPTS {
            assert!(!text.to_lowercase().contains("</script"), "{name}");
        }
        for (name, text) in STYLES {
            assert!(!text.to_lowercase().contains("</style"), "{name}");
        }
    }

    #[test]
    fn nothing_from_elsewhere() {
        // A namespace, not an address.
        let page = document().replace("http://www.w3.org/2000/svg", "");
        for address in [
            "http:", "https:", "ws:", "wss:", "@import", "url(//", "=\"//",
        ] {
            assert!(!page.contains(address), "{address}");
        }
        for url in page.split("url(").skip(1) {
            let url = url.trim_start_matches(['"', '\'']);
            assert!(
                url.starts_with("data:") || url.starts_with('#'),
                "{url:.40}"
            );
        }
    }

    /// Names and views come from others.
    #[test]
    fn no_markup_from_strings() {
        for (name, text) in SCRIPTS {
            for sink in [
                "innerHTML",
                "outerHTML",
                "insertAdjacentHTML",
                "document.write",
                "eval(",
            ] {
                assert!(!text.contains(sink), "{name}: {sink}");
            }
        }
    }

    #[test]
    fn every_message_in_both_languages() {
        for (namespace, table) in messages() {
            for (key, [en, de]) in table {
                assert!(
                    !en.trim().is_empty() && !de.trim().is_empty(),
                    "{namespace}.{key}"
                );
                assert_eq!(placeholders(&en), placeholders(&de), "{namespace}.{key}");
            }
        }
    }

    /// A key written out in `t("…")` exists, for the shell's files in the shared table, for a
    /// game's file in its own or the shared one.
    #[test]
    fn every_message_used_exists() {
        let messages = messages();
        for (name, text) in SCRIPTS {
            let own = messages.get(name.trim_end_matches(".js"));
            for (at, _) in text.match_indices("t(\"") {
                let before = text[..at].chars().next_back();
                if before.is_some_and(|c| c.is_alphanumeric() || c == '_') {
                    continue;
                }
                // `I18n.t` takes the namespace first.
                let mut argument = &text[at + 3..];
                if text[..at].ends_with("I18n.") {
                    match argument.strip_prefix("shared\", \"") {
                        Some(key) => argument = key,
                        None => continue,
                    }
                }
                let Some((key, rest)) = argument.split_once('"') else {
                    continue;
                };
                // Keys put together at run time are checked by the tests below.
                if !rest.starts_with([')', ',']) {
                    continue;
                }
                assert!(
                    own.is_some_and(|table| table.contains_key(key))
                        || messages["shared"].contains_key(key),
                    "{name}: {key}"
                );
            }
        }
    }

    #[test]
    fn every_refusal_has_a_text() {
        use Refusal::*;
        let all = [
            NotAvailable,
            PlayerCount,
            BadOptions,
            BadAction,
            NotSeated,
            AlreadySeated,
            EncryptionRequired,
            TableFull,
            NotYourTurn,
            NotAllowed,
            BetTooSmall,
            BetTooLarge,
            NotEnoughChips,
        ];
        // A new code does not compile until it is added here and above.
        match NotAvailable {
            NotAvailable | PlayerCount | BadOptions | BadAction | NotSeated | AlreadySeated
            | EncryptionRequired | TableFull | NotYourTurn | NotAllowed | BetTooSmall
            | BetTooLarge | NotEnoughChips => {}
        }
        let messages = messages();
        for code in all {
            let code = serde_json::to_value(code).expect("code");
            let key = format!("refusal.{}", code.as_str().expect("string"));
            assert!(messages["shared"].contains_key(&key), "{key}");
        }
    }

    #[test]
    fn every_game_is_there() {
        let messages = messages();
        let shell = script("shell.js");
        for kind in GameKind::ALL {
            let name = kind.wire_name();
            assert!(script(&format!("{name}.js")).contains(&format!("Games.register(\"{name}\"")));
            assert!(messages["shared"].contains_key(&format!("game.{name}")));
            let players = kind.players();
            let row = format!(
                "{name}: {{ min: {}, max: {} }}",
                players.start(),
                players.end()
            );
            assert!(shell.contains(&row), "{row}");
        }
    }

    /// A misspelt option would only show when the host presses Start. Read from lines like
    /// `{ key: "stack", …, default: 1000, …`; a game with its own `wire` is not covered.
    #[test]
    fn the_rules_accept_what_a_form_sends_by_default() {
        for kind in GameKind::ALL {
            let text = script(&format!("{}.js", kind.wire_name()));
            if text.contains("wire(") {
                continue;
            }
            let options: serde_json::Map<_, _> = text
                .lines()
                .filter_map(|line| {
                    let (key, rest) = line.split_once("{ key: \"")?.1.split_once('"')?;
                    let value = rest.split_once("default: ")?.1.split([',', ' ']).next()?;
                    Some((key.to_owned(), serde_json::from_str(value).ok()?))
                })
                .collect();
            let players: Vec<_> = (1..=*kind.players().start() as u32).map(PlayerId).collect();
            let mut pick = |_| 0;
            let mut ctx = Ctx {
                now: 0,
                pick: &mut pick,
            };
            let refused = crate::create(kind, &options.into(), &players, &mut ctx).err();
            assert_ne!(refused, Some(Refusal::BadOptions), "{}", kind.wire_name());
        }
    }

    #[test]
    fn the_development_page_loads_the_same_files() {
        assert!(
            DEV.lines()
                .next()
                .expect("a line")
                .contains("not part of the shipped page")
        );
        for (name, _) in STYLES {
            assert!(DEV.contains(&format!("href=\"{name}\"")), "{name}");
        }
        for (name, _) in SCRIPTS {
            assert!(DEV.contains(&format!("src=\"{name}\"")), "{name}");
        }
    }
}
