use std::collections::HashSet;

use diddy_i18n::{t, t_mark};
use matrix_sdk::ruma::ServerName;

/// One entry of the `/` menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CommandSpec {
    pub name: &'static str,
    /// English; shown with [`diddy_i18n::text`].
    pub description: &'static str,
}

pub const SHRUG: &str = "¯\\_(ツ)_/¯";
pub const TABLEFLIP: &str = "(╯°□°)╯︵ ┻━┻";
pub const UNFLIP: &str = "┬─┬ノ( º_ºノ)";

/// What the `/` menu offers, the most used first.
pub const COMMANDS: [CommandSpec; 21] = [
    CommandSpec {
        name: "me",
        description: t_mark!("Say what you are doing: /me <message>"),
    },
    CommandSpec {
        name: "shrug",
        description: t_mark!("Send ¯\\_(ツ)_/¯: /shrug"),
    },
    CommandSpec {
        name: "notice",
        description: t_mark!("Send a notice, as bots do: /notice <message>"),
    },
    CommandSpec {
        name: "join",
        description: t_mark!("Join rooms: /join <room IDs or addresses>"),
    },
    CommandSpec {
        name: "invite",
        description: t_mark!("Invite people: /invite <user IDs> [-r reason]"),
    },
    CommandSpec {
        name: "leave",
        description: t_mark!("Leave this room or others: /leave [room IDs]"),
    },
    CommandSpec {
        name: "startdm",
        description: t_mark!("Start a chat: /startdm <user IDs>"),
    },
    CommandSpec {
        name: "myroomnick",
        description: t_mark!("Change your name in this room: /myroomnick <name>"),
    },
    CommandSpec {
        name: "myroomavatar",
        description: t_mark!("Change your picture in this room: /myroomavatar [mxc:// address]"),
    },
    CommandSpec {
        name: "kick",
        description: t_mark!("Remove people: /kick <user IDs or servers> [-r reason]"),
    },
    CommandSpec {
        name: "ban",
        description: t_mark!("Ban people: /ban <user IDs or servers> [-r reason]"),
    },
    CommandSpec {
        name: "unban",
        description: t_mark!("Lift a ban: /unban <user IDs>"),
    },
    CommandSpec {
        name: "disinvite",
        description: t_mark!("Take back invites: /disinvite <user IDs> [-r reason]"),
    },
    CommandSpec {
        name: "ignore",
        description: t_mark!("Hide all from people: /ignore <user IDs>"),
    },
    CommandSpec {
        name: "unignore",
        description: t_mark!("Stop ignoring people: /unignore <user IDs>"),
    },
    CommandSpec {
        name: "delete",
        description: t_mark!(
            "Delete recent messages: /delete <user IDs or servers> -past <time, like 1h or 2d> [-t event types] [-r reason]"
        ),
    },
    CommandSpec {
        name: "tableflip",
        description: t_mark!("Send (╯°□°)╯︵ ┻━┻: /tableflip"),
    },
    CommandSpec {
        name: "unflip",
        description: t_mark!("Send ┬─┬ノ( º_ºノ): /unflip"),
    },
    CommandSpec {
        name: "converttodm",
        description: t_mark!("Turn this room into a direct chat: /converttodm"),
    },
    CommandSpec {
        name: "converttoroom",
        description: t_mark!("Turn this direct chat into a room: /converttoroom"),
    },
    CommandSpec {
        name: "acl",
        description: t_mark!(
            "Allow or block servers: /acl [-a allow] [-d deny] [-ra unallow] [-rd undeny]"
        ),
    },
];

/// Commands that only change the text that is sent; the composer runs them.
const TEXT_COMMANDS: [&str; 5] = ["me", "notice", "shrug", "tableflip", "unflip"];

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
    let command = text.strip_prefix('/')?;
    let (name, payload) = command
        .split_once(char::is_whitespace)
        .unwrap_or((command, ""));
    let known = COMMANDS.iter().any(|command| command.name == name);
    if !known || TEXT_COMMANDS.contains(&name) {
        return None;
    }
    Some(room_command(name, payload.trim()).ok_or_else(|| {
        t!(
            "Nothing to do. {{usage}}",
            usage = diddy_i18n::text(description(name))
        )
    }))
}

/// The command `name` with what was typed after it; `None` if that lacks
/// what the command needs.
fn room_command(name: &str, payload: &str) -> Option<SlashCommand> {
    use SlashCommand as C;
    // A name or an address is taken as typed, dashes and all.
    match name {
        "myroomnick" => {
            return (!payload.is_empty()).then(|| C::MyRoomNick {
                nick: payload.to_owned(),
            });
        }
        "myroomavatar" => {
            if payload.is_empty() {
                return Some(C::MyRoomAvatar { mxc: None });
            }
            return is_mxc_uri(payload).then(|| C::MyRoomAvatar {
                mxc: Some(payload.to_owned()),
            });
        }
        _ => {}
    }
    let (content, flags) = split_flags(payload);
    let reason = flags.reason();
    let users = || Some(parse_users(content)).filter(|users| !users.is_empty());
    let targets = || {
        let targets = Targets {
            users: parse_users(content),
            servers: parse_servers(content),
        };
        (!targets.users.is_empty() || !targets.servers.is_empty()).then_some(targets)
    };
    Some(match name {
        "join" => {
            let addresses = words(content, |word| is_room_id(word) || is_room_alias(word));
            if addresses.is_empty() {
                return None;
            }
            C::Join { addresses }
        }
        "leave" => {
            let rooms = words(content, is_room_id);
            // A mistyped room must not leave the one that is open instead.
            if rooms.is_empty() && !payload.is_empty() {
                return None;
            }
            C::Leave { rooms }
        }
        "invite" => C::Invite {
            users: users()?,
            reason,
        },
        "disinvite" => C::Disinvite {
            users: users()?,
            reason,
        },
        "kick" => C::Kick {
            targets: targets()?,
            reason,
        },
        "ban" => C::Ban {
            targets: targets()?,
            reason,
        },
        "unban" => C::Unban { users: users()? },
        "ignore" => C::Ignore { users: users()? },
        "unignore" => C::Unignore { users: users()? },
        "startdm" => C::StartDm { users: users()? },
        "converttodm" => C::ConvertToDm,
        "converttoroom" => C::ConvertToRoom,
        "delete" => C::Delete {
            targets: targets()?,
            past_ms: flags.get("past").and_then(parse_past)?,
            event_types: words(flags.get("t").unwrap_or_default(), |_| true),
            reason,
        },
        "acl" => {
            let servers = |flag| parse_servers(flags.get(flag).unwrap_or_default());
            C::Acl(AclChange {
                allow: servers("a"),
                deny: servers("d"),
                remove_allow: servers("ra"),
                remove_deny: servers("rd"),
            })
        }
        _ => return None,
    })
}

/// The words of `text` that are `wanted`, each once, in their order.
fn words(text: &str, wanted: impl Fn(&str) -> bool) -> Vec<String> {
    let mut seen = HashSet::new();
    text.split_whitespace()
        .filter(|word| wanted(word) && seen.insert(*word))
        .map(str::to_owned)
        .collect()
}

/// The user IDs in a text.
pub fn parse_users(text: &str) -> Vec<String> {
    words(text, is_user_id)
}

/// The server names in a text.
pub fn parse_servers(text: &str) -> Vec<String> {
    words(text, is_server_name)
}

/// The longest a user ID or room address may be, in bytes.
const MAX_ID_BYTES: usize = 255;

/// Whether the text is `sigil`, a local part, `:` and a server.
fn is_named_id(text: &str, sigil: char) -> bool {
    text.len() <= MAX_ID_BYTES
        && !text.contains(|c: char| c.is_whitespace() || c.is_control())
        && text
            .strip_prefix(sigil)
            .and_then(|rest| rest.split_once(':'))
            // Unlike a server typed on its own, `localhost` is fine here.
            .is_some_and(|(local, server)| !local.is_empty() && ServerName::parse(server).is_ok())
}

/// Whether the text is a user ID.
pub fn is_user_id(text: &str) -> bool {
    is_named_id(text, '@')
}

pub fn is_room_id(text: &str) -> bool {
    text.len() <= MAX_ID_BYTES
        && !text.contains(|c: char| c.is_whitespace() || c.is_control())
        && text.strip_prefix('!').is_some_and(|rest| !rest.is_empty())
}

pub fn is_room_alias(text: &str) -> bool {
    is_named_id(text, '#')
}

pub fn is_mxc_uri(text: &str) -> bool {
    text.strip_prefix("mxc://")
        .is_some_and(|rest| !rest.is_empty() && !rest.contains(char::is_whitespace))
}

pub fn is_server_name(text: &str) -> bool {
    let (domain, port) = match text.split_once(':') {
        Some((domain, port)) => (domain, Some(port)),
        None => (text, None),
    };
    let port_fits = port.is_none_or(|port| {
        port.bytes().all(|byte| byte.is_ascii_digit()) && port.parse::<u16>().is_ok()
    });
    let label_fits = |label: &str| {
        !label.is_empty()
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    };
    port_fits
        && domain.len() <= MAX_ID_BYTES
        && domain.split('.').all(label_fits)
        && domain
            .rsplit_once('.')
            .is_some_and(|(_, last)| last.bytes().all(|byte| byte.is_ascii_alphabetic()))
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

/// Splits a command's payload into what comes before its flags, and the flags.
pub fn split_flags(payload: &str) -> (&str, Flags) {
    // Where each flag starts, its name, and where its value starts.
    let mut found: Vec<(usize, &str, usize)> = Vec::new();
    let mut after_space = true;
    for (start, c) in payload.char_indices() {
        if c == '-' && after_space {
            let rest = &payload[start + 1..];
            let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
            let name = &rest[..end];
            if !name.is_empty() && name.bytes().all(|byte| byte.is_ascii_alphabetic()) {
                found.push((start, name, start + 1 + end));
            }
        }
        after_space = c.is_whitespace();
    }
    let content_end = found.first().map_or(payload.len(), |flag| flag.0);
    let flags = found
        .iter()
        .enumerate()
        .map(|(index, &(_, name, value))| {
            let end = found.get(index + 1).map_or(payload.len(), |next| next.0);
            (name.to_owned(), payload[value..end].trim().to_owned())
        })
        .collect();
    (payload[..content_end].trim(), Flags(flags))
}

/// A `-past` value in milliseconds; `None` if it is not one.
pub fn parse_past(input: &str) -> Option<u64> {
    let unit_ms = match input.chars().next_back()? {
        's' => 1_000.0,
        'm' => 60_000.0,
        'h' => 3_600_000.0,
        'd' => 86_400_000.0,
        _ => return None,
    };
    let number = &input[..input.len() - 1];
    // Only digits and a point: no sign, exponent, `inf` or `nan`.
    if !number.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
        return None;
    }
    let ms = (number.parse::<f64>().ok()? * unit_ms).round();
    (ms >= 1.0).then_some(ms as u64)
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

/// The people of `members` who are on one of `servers`.
pub fn users_on_servers<'a>(
    members: impl IntoIterator<Item = &'a str>,
    servers: &[String],
) -> Vec<String> {
    members
        .into_iter()
        .filter(|user| {
            user.split_once(':')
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
        assert!(message.contains("/invite"));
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
    fn a_mistyped_room_does_not_leave_the_open_one() {
        assert!(matches!(
            parse_slash_command("/leave #room:x.org"),
            Some(Err(_))
        ));
        assert!(matches!(parse_slash_command("/leave -r bye"), Some(Err(_))));
    }

    #[test]
    fn hostile_input_is_not_an_identifier() {
        let long = format!("@{}:x.org", "a".repeat(300));
        for bad in [long.as_str(), "@a:", "@a:x org", "@a\u{0}:x.org", "@", ""] {
            assert!(!is_user_id(bad), "{bad:?}");
        }
        assert!(is_user_id("@a:localhost"));
        for bad in [
            "a..org",
            ".org",
            "-a.org",
            "a.org:99999",
            "a.org:+1",
            "*.org",
        ] {
            assert!(!is_server_name(bad), "{bad:?}");
        }
    }

    #[test]
    fn spans_without_a_usable_number_are_refused() {
        for bad in ["infs", "nand", "1e3s", "+1s", ".s", "0.0000001s", "1ü", "ü"] {
            assert_eq!(parse_past(bad), None, "{bad:?}");
        }
        assert_eq!(parse_past(&format!("{}d", "9".repeat(40))), Some(u64::MAX));
        for text in [
            "/delete @a:x.org -past",
            "/delete @a:x.org -past 1w",
            "/delete -past 1d",
        ] {
            assert!(matches!(parse_slash_command(text), Some(Err(_))), "{text}");
        }
    }

    #[test]
    fn every_command_says_how_it_is_typed() {
        for command in COMMANDS {
            let usage = format!("/{}", command.name);
            assert!(command.description.contains(&usage), "{usage}");
        }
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
