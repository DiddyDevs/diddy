//! Commands a bot announces in a room, for the composer's `!` menu.
//!
//! A bot publishes the room state event `dev.diddy.commands` (state key: its
//! Matrix ID) with a prefix and its commands. Everything in it comes from the
//! network: names are plain words and texts are cut. The format is the previous
//! client's (`docs/bot-cards.md` there).

use serde_json::Value;

/// The state event type.
pub const COMMANDS_EVENT: &str = "dev.diddy.commands";

const MAX_COMMANDS: usize = 100;
const MAX_OPTIONS: usize = 10;
const MAX_CHOICES: usize = 25;
/// Suggestions shown at most.
pub const MAX_SUGGESTIONS: usize = 8;

/// One argument of a command: its name, a hint and fixed answers to suggest.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotOption {
    pub name: String,
    pub required: bool,
    pub description: Option<String>,
    pub choices: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotCommand {
    /// Without the prefix.
    pub name: String,
    pub usage: String,
    pub description: String,
    pub options: Vec<BotOption>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotCommandList {
    pub prefix: String,
    pub commands: Vec<BotCommand>,
}

/// A command that fits what is typed, with the prefix of the list it is from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MatchedCommand {
    pub prefix: String,
    pub command: BotCommand,
}

/// Text from the network: control characters gone, trimmed, cut to `max`
/// characters with an ellipsis.
fn short(value: Option<&Value>, max: usize) -> Option<String> {
    let text: String = value?
        .as_str()?
        .chars()
        .filter(|ch| !ch.is_control())
        .collect();
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    if text.chars().count() > max {
        let cut: String = text.chars().take(max - 1).collect();
        Some(format!("{cut}…"))
    } else {
        Some(text.to_owned())
    }
}

fn parse_options(value: Option<&Value>) -> Vec<BotOption> {
    let Some(Value::Array(items)) = value else {
        return Vec::new();
    };
    items
        .iter()
        .take(MAX_OPTIONS)
        .filter_map(|item| {
            let object = item.as_object()?;
            let name = short(object.get("name"), 30)?;
            let choices = match object.get("choices") {
                Some(Value::Array(choices)) => choices
                    .iter()
                    .take(MAX_CHOICES)
                    .filter_map(|choice| short(Some(choice), 40))
                    .collect(),
                _ => Vec::new(),
            };
            Some(BotOption {
                name,
                required: object.get("required") != Some(&Value::Bool(false)),
                description: short(object.get("desc"), 80),
                choices,
            })
        })
        .collect()
}

fn is_prefix(prefix: &str) -> bool {
    let count = prefix.chars().count();
    (1..=2).contains(&count) && prefix.chars().all(|ch| "!%$.,;~?+*-".contains(ch))
}

fn is_command_name(name: &str) -> bool {
    name.chars()
        .all(|ch| ch.is_alphanumeric() || matches!(ch, '_' | '/' | '-'))
}

/// The commands of a state event's content; `None` if it announces none, or is
/// not a version 1 list.
pub fn parse_bot_commands(content: &Value) -> Option<BotCommandList> {
    let object = content.as_object()?;
    if object.get("v").and_then(Value::as_u64) != Some(1) {
        return None;
    }
    let prefix = object.get("prefix")?.as_str()?;
    // One or two punctuation characters; never a letter, which would hijack
    // normal words.
    if !is_prefix(prefix) {
        return None;
    }
    let Some(Value::Array(items)) = object.get("commands") else {
        return None;
    };
    let commands: Vec<BotCommand> = items
        .iter()
        .take(MAX_COMMANDS)
        .filter_map(|item| {
            let object = item.as_object()?;
            let name = short(object.get("name"), 30)?;
            if !is_command_name(&name) {
                return None;
            }
            Some(BotCommand {
                usage: short(object.get("usage"), 120).unwrap_or_else(|| format!("{prefix}{name}")),
                description: short(object.get("desc"), 160).unwrap_or_default(),
                options: parse_options(object.get("options")),
                name,
            })
        })
        .collect();
    (!commands.is_empty()).then(|| BotCommandList {
        prefix: prefix.to_owned(),
        commands,
    })
}

/// The commands that fit what is typed so far, prefix included, in the order
/// the bots announced them.
pub fn match_bot_commands(
    lists: &[BotCommandList],
    typed: &str,
    max: usize,
) -> Vec<MatchedCommand> {
    let mut matches = Vec::new();
    for list in lists {
        let Some(word) = typed.strip_prefix(list.prefix.as_str()) else {
            continue;
        };
        let word = word.to_lowercase();
        for command in &list.commands {
            if command.name.to_lowercase().starts_with(&word) {
                matches.push(MatchedCommand {
                    prefix: list.prefix.clone(),
                    command: command.clone(),
                });
            }
        }
    }
    // A word that is a command in full needs no suggestion any more.
    if let [only] = matches.as_slice()
        && typed
            .strip_prefix(only.prefix.as_str())
            .is_some_and(|word| word.eq_ignore_ascii_case(&only.command.name))
    {
        return Vec::new();
    }
    matches.truncate(max);
    matches
}

/// What to show for the argument being typed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArgumentMatch {
    pub prefix: String,
    pub command: BotCommand,
    pub option: BotOption,
    /// Which argument: 0 is the first after the command.
    pub index: usize,
    /// What of it is typed.
    pub partial: String,
    /// The fixed answers that fit `partial`.
    pub choices: Vec<String>,
}

impl ArgumentMatch {
    /// The hint under the choices: `optional · reason — why`.
    pub fn hint(&self) -> String {
        let mut hint = String::new();
        if !self.option.required {
            hint.push_str(diddy_i18n::t!("optional"));
            hint.push_str(" · ");
        }
        hint.push_str(&self.option.name);
        if let Some(description) = &self.option.description {
            hint.push_str(" — ");
            hint.push_str(description);
        }
        hint
    }
}

/// The argument being typed after a command, e.g. `!mode o` suggests the
/// choices `on` and `off`. `typed` is the whole message up to the cursor. Only
/// one line without quotes is looked at; an argument typed in full needs no
/// suggestion any more.
pub fn match_bot_arguments(lists: &[BotCommandList], typed: &str) -> Option<ArgumentMatch> {
    if typed.contains('\n') {
        return None;
    }
    for list in lists {
        let Some(rest) = typed.strip_prefix(list.prefix.as_str()) else {
            continue;
        };
        let name_end = rest.find(char::is_whitespace)?;
        let (name, after) = rest.split_at(name_end);
        if name.is_empty() {
            continue;
        }
        let arguments = after.trim_start();
        if arguments.contains(['"', '\'']) {
            continue;
        }
        let Some(command) = list
            .commands
            .iter()
            .find(|command| command.name.eq_ignore_ascii_case(name))
        else {
            continue;
        };
        let words: Vec<&str> = arguments.split_whitespace().collect();
        let starts_new = words.is_empty() || arguments.ends_with(char::is_whitespace);
        let index = if starts_new {
            words.len()
        } else {
            words.len() - 1
        };
        let partial = if starts_new {
            ""
        } else {
            words[words.len() - 1]
        };
        let Some(option) = command.options.get(index) else {
            continue;
        };
        let lowered = partial.to_lowercase();
        let mut choices: Vec<String> = option
            .choices
            .iter()
            .filter(|choice| choice.to_lowercase().starts_with(&lowered))
            .cloned()
            .collect();
        if let [only] = choices.as_slice()
            && only.to_lowercase() == lowered
        {
            choices.clear();
        }
        return Some(ArgumentMatch {
            prefix: list.prefix.clone(),
            command: command.clone(),
            option: option.clone(),
            index,
            partial: partial.to_owned(),
            choices,
        });
    }
    None
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn list() -> BotCommandList {
        parse_bot_commands(&json!({
            "v": 1,
            "prefix": "!",
            "commands": [
                { "name": "play", "usage": "!play <link>", "desc": "Play a track" },
                { "name": "pause" },
                {
                    "name": "mode",
                    "usage": "!mode <on|off> [why]",
                    "desc": "Switch mode",
                    "options": [
                        { "name": "setting", "desc": "on or off", "choices": ["on", "off"] },
                        { "name": "why", "required": false }
                    ]
                }
            ]
        }))
        .expect("a list")
    }

    #[test]
    fn a_list_is_parsed_with_defaults() {
        let list = list();
        assert_eq!(list.prefix, "!");
        assert_eq!(list.commands.len(), 3);
        assert_eq!(list.commands[1].usage, "!pause");
        assert_eq!(list.commands[1].description, "");
        let mode = &list.commands[2];
        assert_eq!(mode.options.len(), 2);
        assert!(mode.options[0].required);
        assert!(!mode.options[1].required);
        assert_eq!(mode.options[0].choices, ["on", "off"]);
    }

    #[test]
    fn bad_lists_are_refused() {
        let command = json!([{ "name": "play" }]);
        assert!(parse_bot_commands(&json!({})).is_none());
        assert!(
            parse_bot_commands(&json!({ "v": 2, "prefix": "!", "commands": command })).is_none()
        );
        // A letter would turn normal words into commands.
        assert!(
            parse_bot_commands(&json!({ "v": 1, "prefix": "a", "commands": command })).is_none()
        );
        assert!(
            parse_bot_commands(&json!({ "v": 1, "prefix": "!!!", "commands": command })).is_none()
        );
        assert!(parse_bot_commands(&json!({ "v": 1, "prefix": "!", "commands": [] })).is_none());
        assert!(
            parse_bot_commands(
                &json!({ "v": 1, "prefix": "!", "commands": [{ "name": "a b" }, { "name": 3 }] })
            )
            .is_none()
        );
        assert!(parse_bot_commands(&json!("text")).is_none());
    }

    #[test]
    fn network_text_is_cleaned_and_cut() {
        let long = "x".repeat(200);
        let list = parse_bot_commands(&json!({
            "v": 1,
            "prefix": "%",
            "commands": [{ "name": "ok", "desc": format!("a\u{7}b {long}") }]
        }))
        .expect("a list");
        let desc = &list.commands[0].description;
        assert!(desc.starts_with("ab x"));
        assert_eq!(desc.chars().count(), 160);
        assert!(desc.ends_with('…'));
    }

    #[test]
    fn at_most_a_hundred_commands() {
        let commands: Vec<Value> = (0..150)
            .map(|i| json!({ "name": format!("c{i}") }))
            .collect();
        let list = parse_bot_commands(&json!({ "v": 1, "prefix": "!", "commands": commands }))
            .expect("a list");
        assert_eq!(list.commands.len(), 100);
    }

    #[test]
    fn commands_match_by_prefix_of_the_name() {
        let lists = [list()];
        let names = |typed: &str| -> Vec<String> {
            match_bot_commands(&lists, typed, MAX_SUGGESTIONS)
                .into_iter()
                .map(|m| m.command.name)
                .collect()
        };
        assert_eq!(names("!"), ["play", "pause", "mode"]);
        assert_eq!(names("!pa"), ["pause"]);
        assert_eq!(names("!P"), ["play", "pause"]);
        assert_eq!(names("?p"), Vec::<String>::new());
        assert_eq!(names("hello"), Vec::<String>::new());
        // Typed in full: nothing left to suggest.
        assert_eq!(names("!pause"), Vec::<String>::new());
        assert_eq!(names("!pl"), ["play"]);
        assert_eq!(match_bot_commands(&lists, "!", 2).len(), 2);
    }

    #[test]
    fn arguments_suggest_their_choices() {
        let lists = [list()];
        let matched = match_bot_arguments(&lists, "!mode ").expect("a match");
        assert_eq!(matched.index, 0);
        assert_eq!(matched.choices, ["on", "off"]);
        assert_eq!(matched.hint(), "setting — on or off");
        let matched = match_bot_arguments(&lists, "!mode o").expect("a match");
        assert_eq!((matched.partial.as_str(), matched.index), ("o", 0));
        assert_eq!(matched.choices, ["on", "off"]);
        let matched = match_bot_arguments(&lists, "!mode of").expect("a match");
        assert_eq!(matched.choices, ["off"]);
        // Typed in full.
        let matched = match_bot_arguments(&lists, "!MODE off").expect("a match");
        assert!(matched.choices.is_empty());
    }

    #[test]
    fn the_next_argument_follows_a_space() {
        let lists = [list()];
        let matched = match_bot_arguments(&lists, "!mode on ").expect("a match");
        assert_eq!(matched.index, 1);
        assert!(matched.choices.is_empty());
        assert_eq!(matched.hint(), "optional · why");
        // No third argument.
        assert!(match_bot_arguments(&lists, "!mode on why ").is_none());
    }

    #[test]
    fn arguments_need_a_command_with_options_on_one_line() {
        let lists = [list()];
        assert!(match_bot_arguments(&lists, "!mode").is_none());
        assert!(match_bot_arguments(&lists, "!play ").is_none());
        assert!(match_bot_arguments(&lists, "!unknown x").is_none());
        assert!(match_bot_arguments(&lists, "hello !mode ").is_none());
        assert!(match_bot_arguments(&lists, "!mode \"o").is_none());
        assert!(match_bot_arguments(&lists, "line\n!mode o").is_none());
        assert!(match_bot_arguments(&[], "!mode o").is_none());
    }
}
