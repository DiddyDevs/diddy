use diddy_i18n::{t, t_mark};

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

// todo!("cinny-spec: slash-commands")
pub const COMMANDS: [CommandSpec; 0] = [];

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
    todo!("cinny-spec: slash-commands")
}

/// The user IDs in a text.
pub fn parse_users(text: &str) -> Vec<String> {
    todo!("cinny-spec: slash-commands")
}

/// The server names in a text.
pub fn parse_servers(text: &str) -> Vec<String> {
    todo!("cinny-spec: slash-commands")
}

/// Whether the text is a user ID.
pub fn is_user_id(text: &str) -> bool {
    todo!("cinny-spec: slash-commands")
}

pub fn is_room_id(text: &str) -> bool {
    todo!("cinny-spec: slash-commands")
}

pub fn is_room_alias(text: &str) -> bool {
    todo!("cinny-spec: slash-commands")
}

pub fn is_mxc_uri(text: &str) -> bool {
    text.strip_prefix("mxc://")
        .is_some_and(|rest| !rest.is_empty() && !rest.contains(char::is_whitespace))
}

pub fn is_server_name(text: &str) -> bool {
    todo!("cinny-spec: slash-commands")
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
    todo!("cinny-spec: slash-commands")
}

/// A `-past` value in milliseconds; `None` if it is not one.
pub fn parse_past(input: &str) -> Option<u64> {
    todo!("cinny-spec: slash-commands")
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
    todo!("cinny-spec: slash-commands")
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
