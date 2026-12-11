//! The composer's slash commands that act on rooms and people (`/kick`,
//! `/join`, `/acl`, …), as the previous client has them: the list with its
//! descriptions, and the parsing of what was typed into a [`SlashCommand`].
//!
//! Pure rules only; running a command is `service/slash.rs`. The commands that
//! just change the text to send (`/me`, `/notice`, `/shrug`, `/tableflip`,
//! `/unflip`) are listed here for the menu but parsed by the composer.

/// One entry of the `/` menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CommandSpec {
    pub name: &'static str,
    pub description: &'static str,
}

pub const SHRUG: &str = "¯\\_(ツ)_/¯";
pub const TABLEFLIP: &str = "(╯°□°)╯︵ ┻━┻";
pub const UNFLIP: &str = "┬─┬ノ( º_ºノ)";

/// All commands, in the order of the previous client's menu.
pub const COMMANDS: [CommandSpec; 21] = [
    CommandSpec {
        name: "me",
        description: "Send action message",
    },
    CommandSpec {
        name: "notice",
        description: "Send notice message",
    },
    CommandSpec {
        name: "shrug",
        description: "Send ¯\\_(ツ)_/¯ as message",
    },
    CommandSpec {
        name: "startdm",
        description: "Start direct message with user. Example: /startdm userId1",
    },
    CommandSpec {
        name: "join",
        description: "Join room with address. Example: /join address1 address2",
    },
    CommandSpec {
        name: "leave",
        description: "Leave current room.",
    },
    CommandSpec {
        name: "invite",
        description: "Invite user to room. Example: /invite userId1 userId2 [-r reason]",
    },
    CommandSpec {
        name: "disinvite",
        description: "Disinvite user to room. Example: /disinvite userId1 userId2 [-r reason]",
    },
    CommandSpec {
        name: "kick",
        description: "Kick user from room. Example: /kick userId1 userId2 servername [-r reason]",
    },
    CommandSpec {
        name: "ban",
        description: "Ban user from room. Example: /ban userId1 userId2 servername [-r reason]",
    },
    CommandSpec {
        name: "unban",
        description: "Unban user from room. Example: /unban userId1 userId2",
    },
    CommandSpec {
        name: "ignore",
        description: "Ignore user. Example: /ignore userId1 userId2",
    },
    CommandSpec {
        name: "unignore",
        description: "Unignore user. Example: /unignore userId1 userId2",
    },
    CommandSpec {
        name: "myroomnick",
        description: "Change nick in current room.",
    },
    CommandSpec {
        name: "myroomavatar",
        description: "Change profile picture in current room. Example /myroomavatar mxc://xyzabc",
    },
    CommandSpec {
        name: "converttodm",
        description: "Convert room to direct message",
    },
    CommandSpec {
        name: "converttoroom",
        description: "Convert direct message to room",
    },
    CommandSpec {
        name: "tableflip",
        description: "Send (╯°□°)╯︵ ┻━┻ as message",
    },
    CommandSpec {
        name: "unflip",
        description: "Send ┬─┬ノ( º_ºノ) as message",
    },
    CommandSpec {
        name: "delete",
        description: "Delete messages from users. Example: /delete userId1 servername -past 1d|2h|5m|30s [-t m.room.message] [-r spam]",
    },
    CommandSpec {
        name: "acl",
        description: "Manage server access control list. Example /acl [-a servername1] [-d servername2] [-ra servername1] [-rd servername2]",
    },
];

/// The description of a command, as the usage hint of an error.
pub fn description(name: &str) -> &'static str {
    COMMANDS
        .iter()
        .find(|command| command.name == name)
        .map_or("", |command| command.description)
}

/// The changes of `/acl`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AclChange {
    pub allow: Vec<String>,
    pub deny: Vec<String>,
    pub remove_allow: Vec<String>,
    pub remove_deny: Vec<String>,
}

impl AclChange {
    pub fn is_empty(&self) -> bool {
        self.allow.is_empty()
            && self.deny.is_empty()
            && self.remove_allow.is_empty()
            && self.remove_deny.is_empty()
    }
}

/// Who a moderation command is about: people by ID and whole servers.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Targets {
    pub users: Vec<String>,
    pub servers: Vec<String>,
}

/// A command that acts on the room or its people.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SlashCommand {
    Join {
        addresses: Vec<String>,
    },
    /// Empty: the current room.
    Leave {
        rooms: Vec<String>,
    },
    Invite {
        users: Vec<String>,
        reason: Option<String>,
    },
    Disinvite {
        users: Vec<String>,
        reason: Option<String>,
    },
    Kick {
        targets: Targets,
        reason: Option<String>,
    },
    Ban {
        targets: Targets,
        reason: Option<String>,
    },
    Unban {
        users: Vec<String>,
    },
    Ignore {
        users: Vec<String>,
    },
    Unignore {
        users: Vec<String>,
    },
    MyRoomNick {
        nick: String,
    },
    /// `None`: ask for a picture file.
    MyRoomAvatar {
        mxc: Option<String>,
    },
    StartDm {
        users: Vec<String>,
    },
    ConvertToDm,
    ConvertToRoom,
    Delete {
        targets: Targets,
        /// How far back, in milliseconds.
        past_ms: u64,
        /// Event types to delete; empty: every message.
        event_types: Vec<String>,
        reason: Option<String>,
    },
    Acl(AclChange),
}

/// The command a text asks for. `None` if it is not one of the commands that
/// act on rooms (so it goes out as typed, or is one of the text commands);
/// `Some(Err)` is the message to show for a command that cannot run.
pub fn parse_slash_command(text: &str) -> Option<Result<SlashCommand, String>> {
    let rest = text.strip_prefix('/')?;
    let (name, payload) = match rest.split_once(char::is_whitespace) {
        Some((name, payload)) => (name, payload.trim()),
        None => (rest, ""),
    };
    let command = match name {
        "startdm" => users_only(payload, |users| SlashCommand::StartDm { users }),
        "join" => {
            let addresses: Vec<String> = words(payload)
                .into_iter()
                .filter(|word| is_room_id(word) || is_room_alias(word))
                .map(str::to_owned)
                .collect();
            non_empty(addresses, |addresses| SlashCommand::Join { addresses })
        }
        "leave" => {
            if payload.is_empty() {
                Some(SlashCommand::Leave { rooms: Vec::new() })
            } else {
                let rooms: Vec<String> = words(payload)
                    .into_iter()
                    .filter(|word| is_room_id(word))
                    .map(str::to_owned)
                    .collect();
                non_empty(rooms, |rooms| SlashCommand::Leave { rooms })
            }
        }
        "invite" => {
            let (content, flags) = split_flags(payload);
            non_empty(parse_users(content), |users| SlashCommand::Invite {
                users,
                reason: flags.reason(),
            })
        }
        "disinvite" => {
            let (content, flags) = split_flags(payload);
            non_empty(parse_users(content), |users| SlashCommand::Disinvite {
                users,
                reason: flags.reason(),
            })
        }
        "kick" => {
            let (content, flags) = split_flags(payload);
            targets(content).map(|targets| SlashCommand::Kick {
                targets,
                reason: flags.reason(),
            })
        }
        "ban" => {
            let (content, flags) = split_flags(payload);
            targets(content).map(|targets| SlashCommand::Ban {
                targets,
                reason: flags.reason(),
            })
        }
        "unban" => users_only(payload, |users| SlashCommand::Unban { users }),
        "ignore" => users_only(payload, |users| SlashCommand::Ignore { users }),
        "unignore" => users_only(payload, |users| SlashCommand::Unignore { users }),
        "myroomnick" => (!payload.is_empty()).then(|| SlashCommand::MyRoomNick {
            nick: payload.to_owned(),
        }),
        "myroomavatar" => {
            if payload.is_empty() {
                Some(SlashCommand::MyRoomAvatar { mxc: None })
            } else if is_mxc_uri(payload) {
                Some(SlashCommand::MyRoomAvatar {
                    mxc: Some(payload.to_owned()),
                })
            } else {
                None
            }
        }
        "converttodm" => Some(SlashCommand::ConvertToDm),
        "converttoroom" => Some(SlashCommand::ConvertToRoom),
        "delete" => {
            let (content, flags) = split_flags(payload);
            let past_ms = flags.get("past").and_then(parse_past);
            match (targets(content), past_ms) {
                (Some(targets), Some(past_ms)) => Some(SlashCommand::Delete {
                    targets,
                    past_ms,
                    event_types: flags
                        .get("t")
                        .map(|types| words(types).into_iter().map(str::to_owned).collect())
                        .unwrap_or_default(),
                    reason: flags.reason(),
                }),
                _ => None,
            }
        }
        "acl" => {
            let (_, flags) = split_flags(payload);
            let list = |key: &str| {
                flags
                    .get(key)
                    .map(|value| words(value).into_iter().map(str::to_owned).collect())
                    .unwrap_or_default()
            };
            Some(SlashCommand::Acl(AclChange {
                allow: list("a"),
                deny: list("d"),
                remove_allow: list("ra"),
                remove_deny: list("rd"),
            }))
        }
        // Not one of ours: a text command or something unknown.
        _ => return None,
    };
    Some(command.ok_or_else(|| format!("Nothing to do. {}", description(name))))
}

fn users_only(
    payload: &str,
    build: impl FnOnce(Vec<String>) -> SlashCommand,
) -> Option<SlashCommand> {
    non_empty(parse_users(payload), build)
}

fn non_empty(
    items: Vec<String>,
    build: impl FnOnce(Vec<String>) -> SlashCommand,
) -> Option<SlashCommand> {
    (!items.is_empty()).then(|| build(items))
}

fn targets(content: &str) -> Option<Targets> {
    let targets = Targets {
        users: parse_users(content),
        servers: parse_servers(content),
    };
    (!targets.users.is_empty() || !targets.servers.is_empty()).then_some(targets)
}

/// The space-separated words of a text.
fn words(text: &str) -> Vec<&str> {
    text.split_whitespace().collect()
}

/// The Matrix IDs of people in a text, each once, in order.
pub fn parse_users(text: &str) -> Vec<String> {
    let mut users: Vec<String> = Vec::new();
    for word in words(text) {
        if is_user_id(word) && !users.iter().any(|known| known == word) {
            users.push(word.to_owned());
        }
    }
    users
}

/// The server names in a text, each once, in order.
pub fn parse_servers(text: &str) -> Vec<String> {
    let mut servers: Vec<String> = Vec::new();
    for word in words(text) {
        if is_server_name(word) && !servers.iter().any(|known| known == word) {
            servers.push(word.to_owned());
        }
    }
    servers
}

/// `@local:server`: a local part without spaces or colons, a server.
pub fn is_user_id(text: &str) -> bool {
    let Some(rest) = text.strip_prefix('@') else {
        return false;
    };
    local_and_server(rest)
}

fn local_and_server(rest: &str) -> bool {
    match rest.split_once(':') {
        Some((local, server)) => {
            !local.is_empty()
                && !local.contains(char::is_whitespace)
                && !server.is_empty()
                && !server.contains(char::is_whitespace)
        }
        None => false,
    }
}

pub fn is_room_id(text: &str) -> bool {
    text.len() > 1 && text.starts_with('!') && !text.contains(char::is_whitespace)
}

pub fn is_room_alias(text: &str) -> bool {
    text.strip_prefix('#').is_some_and(local_and_server)
}

pub fn is_mxc_uri(text: &str) -> bool {
    text.strip_prefix("mxc://")
        .is_some_and(|rest| !rest.is_empty() && !rest.contains(char::is_whitespace))
}

/// A domain name, optionally with a port: `example.org`, `matrix.example.org:8448`.
///
/// The previous client matched anywhere in a word, so `/ban @a:example.org`
/// banned the whole server; this one has to match the whole word.
pub fn is_server_name(text: &str) -> bool {
    let (host, port) = match text.split_once(':') {
        Some((host, port)) => (host, Some(port)),
        None => (text, None),
    };
    if let Some(port) = port
        && (port.is_empty() || port.len() > 5 || !port.bytes().all(|b| b.is_ascii_digit()))
    {
        return false;
    }
    let labels: Vec<&str> = host.split('.').collect();
    let Some((tld, domain)) = labels.split_last() else {
        return false;
    };
    !domain.is_empty()
        && domain.iter().all(|label| {
            !label.is_empty()
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
        && tld.len() >= 2
        && tld.bytes().all(|b| b.is_ascii_alphabetic())
}

/// The flags (`-r reason`, `-past 1d`) at the end of a command.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Flags(Vec<(String, String)>);

impl Flags {
    /// The value of a flag; the last one wins if it is given twice.
    pub fn get(&self, key: &str) -> Option<&str> {
        self.0
            .iter()
            .rev()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value.as_str())
    }

    /// The `-r` reason; none if empty.
    pub fn reason(&self) -> Option<String> {
        self.get("r")
            .filter(|reason| !reason.is_empty())
            .map(str::to_owned)
    }
}

/// Splits a payload at its first flag: what comes before it, and the flags.
/// A flag is `-name` at the start or after a space, with letters, digits or `_`.
pub fn split_flags(payload: &str) -> (&str, Flags) {
    // (start of the flag with the space before it, end of its name, its name)
    let mut found: Vec<(usize, usize, &str)> = Vec::new();
    let mut previous: Option<(usize, char)> = None;
    let mut skip_until = 0;
    for (index, ch) in payload.char_indices() {
        let before = previous.replace((index, ch));
        if index < skip_until || ch != '-' {
            continue;
        }
        let lead = match before {
            None => index,
            Some((at, space)) if space.is_whitespace() => at,
            Some(_) => continue,
        };
        let name_start = index + 1;
        let name_len: usize = payload[name_start..]
            .chars()
            .take_while(|ch| ch.is_alphanumeric() || *ch == '_')
            .map(char::len_utf8)
            .sum();
        if name_len == 0 {
            continue;
        }
        let name_end = name_start + name_len;
        found.push((lead, name_end, &payload[name_start..name_end]));
        skip_until = name_end;
    }
    let Some(&(first, _, _)) = found.first() else {
        return (payload, Flags::default());
    };
    let flags = found
        .iter()
        .enumerate()
        .map(|(i, &(_, name_end, name))| {
            let end = found.get(i + 1).map_or(payload.len(), |next| next.0);
            (name.to_owned(), payload[name_end..end].trim().to_owned())
        })
        .collect();
    (&payload[..first], Flags(flags))
}

/// `-past` values: `1d`, `2h`, `5m`, `30s`, also `1.5d`. In milliseconds.
pub fn parse_past(input: &str) -> Option<u64> {
    let unit = input.chars().last()?;
    let factor: f64 = match unit {
        'd' => 86_400_000.0,
        'h' => 3_600_000.0,
        'm' => 60_000.0,
        's' => 1_000.0,
        _ => return None,
    };
    let number = &input[..input.len() - 1];
    let valid = !number.is_empty()
        && number.split('.').count() <= 2
        && number
            .split('.')
            .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()));
    if !valid {
        return None;
    }
    let value: f64 = number.parse().ok()?;
    let ms = (value * factor).round();
    (1.0..3.0e14).contains(&ms).then_some(ms as u64)
}

/// How long a `-past` span reads in a sentence: `1 day`, `2 hours`.
pub fn describe_past(past_ms: u64) -> String {
    let plural = |value: f64, unit: &str| {
        let text = if (value - value.round()).abs() < 0.05 {
            format!("{}", value.round() as u64)
        } else {
            format!("{value:.1}")
        };
        if text == "1" {
            format!("{text} {unit}")
        } else {
            format!("{text} {unit}s")
        }
    };
    let ms = past_ms as f64;
    if past_ms >= 86_400_000 {
        plural(ms / 86_400_000.0, "day")
    } else if past_ms >= 3_600_000 {
        plural(ms / 3_600_000.0, "hour")
    } else if past_ms >= 60_000 {
        plural(ms / 60_000.0, "minute")
    } else {
        plural(ms / 1_000.0, "second")
    }
}

/// People of `members` whose ID ends in one of `servers` (`@a:example.org`
/// for `example.org`).
pub fn users_on_servers<'a>(
    members: impl IntoIterator<Item = &'a str>,
    servers: &[String],
) -> Vec<String> {
    members
        .into_iter()
        .filter(|id| {
            id.split_once(':')
                .is_some_and(|(_, server)| servers.iter().any(|wanted| wanted == server))
        })
        .map(str::to_owned)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> SlashCommand {
        parse_slash_command(text)
            .expect("a command")
            .expect("parses")
    }

    #[test]
    fn the_menu_lists_every_command_once_in_the_old_order() {
        let names: Vec<&str> = COMMANDS.iter().map(|command| command.name).collect();
        assert_eq!(names[..3], ["me", "notice", "shrug"]);
        assert_eq!(names.last(), Some(&"acl"));
        let mut sorted = names.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), COMMANDS.len());
        assert_eq!(description("notice"), "Send notice message");
        assert_eq!(description("shrug"), "Send ¯\\_(ツ)_/¯ as message");
    }

    #[test]
    fn user_ids_are_whole_words() {
        assert!(is_user_id("@alice:example.org"));
        assert!(!is_user_id("alice:example.org"));
        assert!(!is_user_id("@:example.org"));
        assert!(!is_user_id("@alice"));
        assert_eq!(
            parse_users("@a:x.org  @b:y.org @a:x.org nope"),
            ["@a:x.org", "@b:y.org"]
        );
    }

    #[test]
    fn server_names_are_not_taken_from_user_ids() {
        assert!(is_server_name("example.org"));
        assert!(is_server_name("matrix.example.org:8448"));
        assert!(!is_server_name("@a:example.org"));
        assert!(!is_server_name("localhost"));
        assert!(!is_server_name("example.org:"));
        assert!(!is_server_name("exa mple.org"));
        assert!(!is_server_name("example.1"));
        assert_eq!(
            parse_servers("@a:x.org evil.example kick"),
            ["evil.example"]
        );
    }

    #[test]
    fn room_addresses() {
        assert!(is_room_id("!abc:example.org"));
        assert!(is_room_id("!abc"));
        assert!(!is_room_id("!"));
        assert!(is_room_alias("#room:example.org"));
        assert!(!is_room_alias("#room"));
        assert!(is_mxc_uri("mxc://example.org/abc"));
        assert!(!is_mxc_uri("https://example.org/abc"));
        assert!(!is_mxc_uri("mxc://"));
    }

    #[test]
    fn flags_are_split_off_the_end() {
        let (content, flags) = split_flags("@a:x.org @b:x.org -r too noisy -z 1");
        assert_eq!(content, "@a:x.org @b:x.org");
        assert_eq!(flags.get("r"), Some("too noisy"));
        assert_eq!(flags.get("z"), Some("1"));
        assert_eq!(flags.get("q"), None);
        let (content, flags) = split_flags("-r only");
        assert_eq!((content, flags.get("r")), ("", Some("only")));
        let (content, flags) = split_flags("@a:x.org");
        assert_eq!((content, flags), ("@a:x.org", Flags::default()));
        // A dash inside a word, or alone, is no flag.
        let (content, flags) = split_flags("@a-b:x.org - -");
        assert_eq!((content, flags), ("@a-b:x.org - -", Flags::default()));
        // The last of two equal flags wins.
        let (_, flags) = split_flags("-r a -r b");
        assert_eq!(flags.reason().as_deref(), Some("b"));
    }

    #[test]
    fn an_empty_reason_is_no_reason() {
        let (_, flags) = split_flags("@a:x.org -r");
        assert_eq!(flags.reason(), None);
    }

    #[test]
    fn invite_takes_several_people_and_a_reason() {
        assert_eq!(
            parse("/invite @a:x.org @b:x.org -r come in"),
            SlashCommand::Invite {
                users: vec!["@a:x.org".into(), "@b:x.org".into()],
                reason: Some("come in".into()),
            }
        );
        assert_eq!(
            parse("/disinvite @a:x.org"),
            SlashCommand::Disinvite {
                users: vec!["@a:x.org".into()],
                reason: None,
            }
        );
    }

    #[test]
    fn kick_and_ban_take_people_and_servers() {
        assert_eq!(
            parse("/ban @a:x.org spam.example -r spam"),
            SlashCommand::Ban {
                targets: Targets {
                    users: vec!["@a:x.org".into()],
                    servers: vec!["spam.example".into()],
                },
                reason: Some("spam".into()),
            }
        );
        assert!(matches!(
            parse("/kick @a:x.org"),
            SlashCommand::Kick { reason: None, .. }
        ));
        assert_eq!(
            parse("/unban @a:x.org @b:x.org"),
            SlashCommand::Unban {
                users: vec!["@a:x.org".into(), "@b:x.org".into()]
            }
        );
    }

    #[test]
    fn join_and_leave() {
        assert_eq!(
            parse("/join #a:x.org !b:x.org junk"),
            SlashCommand::Join {
                addresses: vec!["#a:x.org".into(), "!b:x.org".into()]
            }
        );
        assert_eq!(parse("/leave"), SlashCommand::Leave { rooms: vec![] });
        assert_eq!(
            parse("/leave !b:x.org"),
            SlashCommand::Leave {
                rooms: vec!["!b:x.org".into()]
            }
        );
    }

    #[test]
    fn room_profile_and_direct_commands() {
        assert_eq!(
            parse("/myroomnick  Captain  Al "),
            SlashCommand::MyRoomNick {
                nick: "Captain  Al".into()
            }
        );
        assert_eq!(
            parse("/myroomavatar"),
            SlashCommand::MyRoomAvatar { mxc: None }
        );
        assert_eq!(
            parse("/myroomavatar mxc://x.org/abc"),
            SlashCommand::MyRoomAvatar {
                mxc: Some("mxc://x.org/abc".into())
            }
        );
        assert_eq!(parse("/converttodm"), SlashCommand::ConvertToDm);
        assert_eq!(parse("/converttoroom"), SlashCommand::ConvertToRoom);
        assert_eq!(
            parse("/startdm @a:x.org"),
            SlashCommand::StartDm {
                users: vec!["@a:x.org".into()]
            }
        );
        assert!(matches!(
            parse("/ignore @a:x.org"),
            SlashCommand::Ignore { .. }
        ));
    }

    #[test]
    fn delete_needs_a_span() {
        assert_eq!(
            parse("/delete @a:x.org -past 2h -t m.room.message m.sticker -r spam"),
            SlashCommand::Delete {
                targets: Targets {
                    users: vec!["@a:x.org".into()],
                    servers: vec![],
                },
                past_ms: 7_200_000,
                event_types: vec!["m.room.message".into(), "m.sticker".into()],
                reason: Some("spam".into()),
            }
        );
        let Some(Err(message)) = parse_slash_command("/delete @a:x.org") else {
            panic!("expected an error");
        };
        assert!(message.contains("-past"));
    }

    #[test]
    fn acl_lists() {
        assert_eq!(
            parse("/acl -a good.org -d bad.org worse.org -ra old.org -rd gone.org"),
            SlashCommand::Acl(AclChange {
                allow: vec!["good.org".into()],
                deny: vec!["bad.org".into(), "worse.org".into()],
                remove_allow: vec!["old.org".into()],
                remove_deny: vec!["gone.org".into()],
            })
        );
        let SlashCommand::Acl(change) = parse("/acl") else {
            panic!("expected /acl");
        };
        assert!(change.is_empty());
    }

    #[test]
    fn commands_without_what_they_need_explain_themselves() {
        let Some(Err(message)) = parse_slash_command("/invite nobody") else {
            panic!("expected an error");
        };
        assert!(message.starts_with("Nothing to do."));
        assert!(message.contains("/invite userId1 userId2 [-r reason]"));
        assert!(matches!(parse_slash_command("/kick"), Some(Err(_))));
        assert!(matches!(parse_slash_command("/myroomnick"), Some(Err(_))));
        assert!(matches!(
            parse_slash_command("/myroomavatar https://x.org/a.png"),
            Some(Err(_))
        ));
    }

    #[test]
    fn other_text_is_not_ours() {
        assert_eq!(parse_slash_command("hello"), None);
        assert_eq!(parse_slash_command("/me waves"), None);
        assert_eq!(parse_slash_command("/shrug"), None);
        assert_eq!(parse_slash_command("/unknown @a:x.org"), None);
        assert_eq!(parse_slash_command("/"), None);
    }

    #[test]
    fn past_spans() {
        assert_eq!(parse_past("1d"), Some(86_400_000));
        assert_eq!(parse_past("1.5d"), Some(129_600_000));
        assert_eq!(parse_past("30s"), Some(30_000));
        assert_eq!(parse_past("5m"), Some(300_000));
        assert_eq!(parse_past("0s"), None);
        assert_eq!(parse_past("d"), None);
        assert_eq!(parse_past("1"), None);
        assert_eq!(parse_past("1w"), None);
        assert_eq!(parse_past("1..5d"), None);
        assert_eq!(parse_past("-1d"), None);
        assert_eq!(parse_past(""), None);
    }

    #[test]
    fn past_spans_read_in_a_sentence() {
        assert_eq!(describe_past(86_400_000), "1 day");
        assert_eq!(describe_past(2 * 3_600_000), "2 hours");
        assert_eq!(describe_past(129_600_000), "1.5 days");
        assert_eq!(describe_past(300_000), "5 minutes");
        assert_eq!(describe_past(1_000), "1 second");
    }

    #[test]
    fn people_of_a_server() {
        let members = ["@a:x.org", "@b:y.org", "@c:ex.x.org", "@d:x.org:8448"];
        assert_eq!(
            users_on_servers(members, &["x.org".to_owned()]),
            ["@a:x.org"]
        );
        assert_eq!(
            users_on_servers(members, &["x.org:8448".to_owned(), "y.org".to_owned()]),
            ["@b:y.org", "@d:x.org:8448"]
        );
    }
}
