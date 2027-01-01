//! The command line made from the commands: `message.send` with the fields `room` and `text` is
//! `diddy message send <room> <text>`.

use std::collections::BTreeMap;

use clap::{Arg, ArgAction, ArgMatches, Command as Clap};
use serde_json::{Map, Value, json};

use crate::command::{Command, Permission, Place, commands};
use crate::failure::Failure;

/// How a field is written on the command line.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Kind {
    Text,
    Number,
    /// `--unread`. `--no-markdown` if the field is on by itself.
    Switch {
        on_by_itself: bool,
    },
    /// `on` or `off`, for a field that has to be given.
    OnOff,
    /// One of these words.
    Word(Vec<String>),
    /// Several of the kind.
    List(Box<Kind>),
}

/// The words of an enum, written as a list or, with a description each, as alternatives.
fn words(schema: &Value) -> Option<Vec<String>> {
    let text = |value: &Value| value.as_str().map(str::to_owned);
    if let Some(words) = schema.get("enum").and_then(Value::as_array) {
        return Some(words.iter().filter_map(text).collect());
    }
    let alternatives = schema.get("oneOf")?.as_array()?;
    let mut found = Vec::new();
    for alternative in alternatives {
        match alternative.get("const").and_then(text) {
            Some(word) => found.push(word),
            None => found.extend(words(alternative)?),
        }
    }
    Some(found)
}

fn kind(schema: &Value, required: bool) -> Kind {
    // An optional field may be null as well.
    if let Some(choices) = schema.get("anyOf").and_then(Value::as_array)
        && let Some(choice) = choices.iter().find(|choice| choice["type"] != "null")
    {
        return kind(choice, required);
    }
    if let Some(words) = words(schema) {
        return Kind::Word(words);
    }
    let kinds = match &schema["type"] {
        Value::Array(kinds) => kinds.iter().filter_map(Value::as_str).collect(),
        kind => vec![kind.as_str().unwrap_or("string")],
    };
    match kinds.iter().find(|kind| **kind != "null") {
        Some(&"boolean") if required => Kind::OnOff,
        Some(&"boolean") => Kind::Switch {
            on_by_itself: schema["default"] == true,
        },
        Some(&"integer") => Kind::Number,
        Some(&"array") => Kind::List(Box::new(kind(&schema["items"], true))),
        _ => Kind::Text,
    }
}

struct Field<'a> {
    name: &'a str,
    about: &'a str,
    kind: Kind,
    required: bool,
}

fn fields(command: &Command) -> Vec<Field<'_>> {
    let required = command.schema["required"].as_array();
    let is_required =
        |name: &str| required.is_some_and(|names| names.iter().any(|required| required == name));
    let mut found = Vec::new();
    for (name, schema) in command.schema["properties"]
        .as_object()
        .into_iter()
        .flatten()
    {
        let required = is_required(name);
        found.push(Field {
            name,
            about: schema["description"].as_str().unwrap_or_default(),
            kind: kind(schema, required),
            required,
        });
    }
    found
}

/// The name of the option: `reply_to` is `--reply-to`.
fn option(field: &Field<'_>) -> String {
    let name = field.name.replace('_', "-");
    match field.kind {
        Kind::Switch { on_by_itself: true } => format!("no-{name}"),
        _ => name,
    }
}

fn argument(field: &Field<'_>, position: Option<usize>) -> Arg {
    let mut arg = Arg::new(field.name.to_owned()).help(field.about.to_owned());
    arg = match position {
        Some(position) => arg.index(position + 1),
        None => arg.long(option(field)),
    };
    // With --input the fields are in there.
    if field.required {
        arg = arg.required_unless_present("input");
    }
    let (list, kind) = match &field.kind {
        Kind::List(kind) => (true, &**kind),
        kind => (false, kind),
    };
    if list {
        arg = arg.action(ArgAction::Append);
        if position.is_some() {
            arg = arg.num_args(1..);
        }
    }
    match kind {
        Kind::Switch { .. } => arg.action(ArgAction::SetTrue),
        Kind::OnOff => arg.value_parser(["on", "off"]),
        Kind::Word(words) => arg.value_parser(clap::builder::PossibleValuesParser::new(words)),
        Kind::Number => arg
            .value_name("number")
            .value_parser(clap::value_parser!(u64)),
        // A text may begin with a dash: `- one\n- two`.
        Kind::Text | Kind::List(_) => arg.allow_hyphen_values(position.is_some()),
    }
}

fn subcommand(name: &str, command: &Command) -> Clap {
    let mut about = command.about.to_owned();
    if command.place == Place::Desktop {
        about.push_str(" (takes the desktop app and starts it)");
    }
    let mut clap = Clap::new(name.to_owned()).about(about).arg(
        Arg::new("input")
            .long("input")
            .value_name("json")
            .help("All fields as one JSON object instead; `-` reads it from the standard input"),
    );
    for field in fields(command) {
        let position = command
            .positional
            .iter()
            .position(|name| *name == field.name);
        clap = clap.arg(argument(&field, position));
    }
    clap
}

/// Adds all commands but those of the sign-in, which has a conversation of its own.
pub fn add_commands(mut root: Clap) -> Clap {
    let mut groups: BTreeMap<&str, Vec<&Command>> = BTreeMap::new();
    for command in commands() {
        if command.permission == Permission::Person {
            continue;
        }
        let words: Vec<_> = command.words().collect();
        match words.as_slice() {
            [name] => root = root.subcommand(subcommand(name, command)),
            [group, _] => groups.entry(group).or_default().push(command),
            _ => {}
        }
    }
    for (group, commands) in groups {
        let mut clap = Clap::new(group)
            .about(about_group(group))
            .subcommand_required(true)
            .arg_required_else_help(true);
        for command in commands {
            let name = command.words().last().unwrap_or(command.name);
            clap = clap.subcommand(subcommand(name, command));
        }
        root = root.subcommand(clap);
    }
    root
}

fn about_group(group: &str) -> &'static str {
    match group {
        "account" => "The accounts and how the own one shows",
        "app" => "The desktop app",
        "call" => "Calls, in the desktop app",
        "dm" => "Direct chats",
        "event" => "What happens in the rooms",
        "invite" => "Invites to rooms",
        "member" => "Remove people from rooms",
        "message" => "Read and send messages",
        "poll" => "Polls",
        "profile" => "The own profile",
        "room" => "Rooms",
        "schedule" => "Messages that go out later",
        "soundboard" => "The soundboard, in calls of the desktop app",
        "space" => "Spaces",
        "stream" => "Stream the screen, in the desktop app",
        "thread" => "Threads",
        "user" => "People",
        _ => "",
    }
}

/// The input of a command from what was typed. `read_stdin` reads the standard input for a `-`.
pub fn input(
    command: &Command,
    matches: &ArgMatches,
    read_stdin: impl Fn() -> std::io::Result<String>,
) -> Result<Value, Failure> {
    let mut input = Map::new();
    if let Some(json) = matches.get_one::<String>("input") {
        let json = if json == "-" {
            read_stdin()?
        } else {
            json.clone()
        };
        input = serde_json::from_str(&json)
            .map_err(|err| Failure::invalid(format!("--input: {err}")))?;
    }
    for field in fields(command) {
        let (list, kind) = match &field.kind {
            Kind::List(kind) => (true, &**kind),
            kind => (false, kind),
        };
        let values: Vec<Value> = match kind {
            Kind::Switch { on_by_itself } => {
                if matches.get_flag(field.name) {
                    input.insert(field.name.to_owned(), json!(!on_by_itself));
                }
                continue;
            }
            Kind::Number => matches
                .get_many::<u64>(field.name)
                .into_iter()
                .flatten()
                .map(|number| json!(number))
                .collect(),
            _ => {
                let mut found = Vec::new();
                for text in matches.get_many::<String>(field.name).into_iter().flatten() {
                    found.push(match kind {
                        Kind::OnOff => json!(text == "on"),
                        _ if field.name == "text" && text == "-" => json!(read_stdin()?.trim_end()),
                        // The process that opens the file runs in another folder.
                        _ if field.name == "path" => json!(std::path::absolute(text)?),
                        _ => json!(text),
                    });
                }
                found
            }
        };
        if list && !values.is_empty() {
            input.insert(field.name.to_owned(), values.into());
        } else if let Some(value) = values.into_iter().next() {
            input.insert(field.name.to_owned(), value);
        }
    }
    Ok(Value::Object(input))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::find;

    fn typed(line: &[&str]) -> Result<(&'static str, Value), String> {
        let root = add_commands(Clap::new("diddy"));
        let line = std::iter::once("diddy").chain(line.iter().copied());
        let matches = root
            .try_get_matches_from(line)
            .map_err(|err| err.to_string())?;
        let (mut name, mut matches) = matches.subcommand().unwrap();
        let mut whole = name.to_owned();
        if find(&whole).is_none() {
            (name, matches) = matches.subcommand().unwrap();
            whole = format!("{whole}.{name}");
        }
        let command = find(&whole).unwrap();
        let input = input(command, matches, || Ok("from stdin\n".into()));
        Ok((command.name, input.map_err(|err| err.message)?))
    }

    #[test]
    fn the_command_line_is_sound() {
        add_commands(Clap::new("diddy")).debug_assert();
        for command in commands() {
            let group = command.words().next().unwrap();
            let is_group = command.words().count() == 2 && group != "login";
            assert!(!is_group || !about_group(group).is_empty(), "{group}");
        }
    }

    #[test]
    fn fields_are_typed_by_position_or_by_name() {
        assert_eq!(
            typed(&[
                "message",
                "send",
                "Lounge",
                "- one",
                "--reply-to",
                "$1",
                "--no-markdown"
            ]),
            Ok((
                "message.send",
                json!({ "room": "Lounge", "text": "- one", "reply_to": "$1", "markdown": false }),
            ))
        );
        assert_eq!(
            typed(&["room", "list", "--unread", "--limit", "5"])
                .unwrap()
                .1,
            json!({ "unread": true, "limit": 5 })
        );
        assert_eq!(typed(&["status"]).unwrap(), ("status", json!({})));
        assert_eq!(
            typed(&["call", "microphone", "off"]).unwrap().1,
            json!({ "on": false })
        );
    }

    #[test]
    fn what_was_missed_is_asked_for() {
        assert_eq!(
            typed(&["message", "list", "Lounge", "--thread", "$1"]).unwrap(),
            ("message.list", json!({ "room": "Lounge", "thread": "$1" }))
        );
        assert_eq!(
            typed(&["thread", "list", "Lounge"]).unwrap(),
            ("thread.list", json!({ "room": "Lounge" }))
        );
        assert_eq!(
            typed(&["inbox", "--mentions"]).unwrap(),
            ("inbox", json!({ "mentions": true }))
        );
    }

    #[test]
    fn several_values_are_a_list() {
        assert_eq!(
            typed(&[
                "poll", "create", "Lounge", "Lunch?", "--answer", "Yes", "--answer", "No"
            ])
            .unwrap()
            .1,
            json!({ "room": "Lounge", "question": "Lunch?", "answer": ["Yes", "No"] })
        );
        assert_eq!(
            typed(&["poll", "vote", "Lounge", "$p", "1", "3"])
                .unwrap()
                .1,
            json!({ "room": "Lounge", "message": "$p", "answers": [1, 3] })
        );
        assert_eq!(
            typed(&["event", "wait", "--kinds", "message", "--kinds", "call"])
                .unwrap()
                .1,
            json!({ "kinds": ["message", "call"] })
        );
    }

    #[test]
    fn what_is_long_comes_from_the_standard_input() {
        assert_eq!(
            typed(&["message", "send", "Lounge", "-"]).unwrap().1["text"],
            "from stdin"
        );
        let json = r#"{ "room": "Lounge", "text": "x" }"#;
        assert_eq!(
            typed(&["message", "send", "--input", json]).unwrap().1,
            json!({ "room": "Lounge", "text": "x" })
        );
    }

    #[test]
    fn a_path_is_whole_when_it_is_sent() {
        let sent = typed(&["message", "send-file", "Lounge", "cat.png"])
            .unwrap()
            .1;
        let path = std::path::PathBuf::from(sent["path"].as_str().unwrap());
        assert!(path.is_absolute() && path.ends_with("cat.png"));
    }

    #[test]
    fn mistakes_are_told_before_anything_starts() {
        assert!(
            typed(&["message", "send", "Lounge"])
                .unwrap_err()
                .contains("text")
        );
        assert!(typed(&["room", "list", "--limit", "many"]).is_err());
        assert!(
            typed(&["account", "presence", "asleep"])
                .unwrap_err()
                .contains("do-not-disturb")
        );
        assert!(typed(&["login", "password"]).is_err());
    }
}
