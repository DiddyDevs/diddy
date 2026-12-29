//! `m.room.server_acl`: which servers may take part in a room. The rules for
//! `/acl`; reading and writing the event is in `service/slash.rs`.

use anyhow::{Context as _, Result};
use matrix_sdk::ruma::events::room::server_acl::RoomServerAclEventContent;
use serde_json::Value;

use crate::slash_commands::AclChange;
use diddy_i18n::t;

pub(crate) const SERVER_ACL_EVENT: &str = "m.room.server_acl";

/// The content of the event.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerAcl {
    pub allow: Vec<String>,
    pub deny: Vec<String>,
    pub allow_ip_literals: bool,
}

impl ServerAcl {
    /// What a room without the event allows: everything.
    pub fn open() -> Self {
        Self {
            allow: vec!["*".to_owned()],
            deny: Vec::new(),
            allow_ip_literals: true,
        }
    }

    /// For the room's current state, as `Allowed: … Denied: …`.
    pub fn summary(&self) -> String {
        let list = |servers: &[String]| {
            if servers.is_empty() {
                t!("none").to_owned()
            } else {
                servers.join(", ")
            }
        };
        t!(
            "Allowed servers: {{allowed}}. Denied servers: {{denied}}.",
            allowed = list(&self.allow),
            denied = list(&self.deny)
        )
    }

    /// Whether `server` may take part.
    pub fn permits(&self, server: &str) -> bool {
        matrix_sdk::ruma::ServerName::parse(server).is_ok_and(|name| {
            RoomServerAclEventContent::new(
                self.allow_ip_literals,
                self.allow.clone(),
                self.deny.clone(),
            )
            .is_allowed(&name)
        })
    }
}

/// The list in the content of the event; `None` without the event or after a
/// redaction, which leaves the content empty. One that cannot be read is an
/// error: a change made without it would replace it.
pub(crate) fn from_content(content: &Value) -> Result<Option<ServerAcl>> {
    if content.is_null() || content.as_object().is_some_and(serde_json::Map::is_empty) {
        return Ok(None);
    }
    let content: RoomServerAclEventContent = serde_json::from_value(content.clone())
        .context(t!("The server list of this room cannot be read."))?;
    Ok(Some(ServerAcl {
        allow: content.allow,
        deny: content.deny,
        allow_ip_literals: content.allow_ip_literals,
    }))
}

/// The list after `change`.
pub fn apply_change(current: Option<&ServerAcl>, change: &AclChange) -> ServerAcl {
    let mut acl = current.cloned().unwrap_or_else(ServerAcl::open);
    let edit = |list: &mut Vec<String>, add: &[String], remove: &[String]| {
        list.extend_from_slice(add);
        list.retain(|server| !remove.contains(server));
        list.sort();
        list.dedup();
    };
    edit(&mut acl.allow, &change.allow, &change.remove_allow);
    edit(&mut acl.deny, &change.deny, &change.remove_deny);
    acl
}

/// Refuses a list that would lock out the user's own server: the server would
/// not accept it, or the room would go dark for the user.
pub fn check(acl: &ServerAcl, own_server: &str) -> Result<(), String> {
    if acl.permits(own_server) {
        Ok(())
    } else {
        Err(diddy_i18n::t!(
            "That would block your own server, {{server}}. Nothing was changed.",
            server = own_server
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn change(allow: &[&str], deny: &[&str], ra: &[&str], rd: &[&str]) -> AclChange {
        let own = |list: &[&str]| list.iter().map(|s| (*s).to_owned()).collect();
        AclChange {
            allow: own(allow),
            deny: own(deny),
            remove_allow: own(ra),
            remove_deny: own(rd),
        }
    }

    #[test]
    fn checks_the_host_regardless_of_case_and_port() {
        let mut acl = apply_change(None, &change(&[], &["EXAMPLE.org"], &[], &[]));
        assert!(check(&acl, "example.org:8448").is_err());
        acl.deny.clear();
        acl.allow = vec!["Example.org".into()];
        assert!(check(&acl, "example.org:8448").is_ok());
        acl.allow = vec!["*".into()];
        acl.allow_ip_literals = false;
        assert!(check(&acl, "[::1]:8448").is_err());
    }

    #[test]
    fn wildcards() {
        let glob_matches = |pattern: &str, host: &str| {
            ServerAcl {
                allow: vec![pattern.to_owned()],
                ..ServerAcl::open()
            }
            .permits(host)
        };
        assert!(glob_matches("*", "example.org"));
        assert!(glob_matches("*.example.org", "a.example.org"));
        assert!(!glob_matches("*.example.org", "example.org"));
        assert!(glob_matches("exa?ple.org", "example.org"));
        assert!(glob_matches("*.org", "a.b.org"));
        assert!(!glob_matches("a*b", "acd"));
        assert!(glob_matches("a*b*c", "aXbYbZc"));
        assert!(!glob_matches("", "a"));
    }

    #[test]
    fn denying_in_a_room_without_a_list_keeps_everyone_else() {
        let acl = apply_change(None, &change(&[], &["bad.org"], &[], &[]));
        assert_eq!(acl.allow, ["*"]);
        assert_eq!(acl.deny, ["bad.org"]);
        assert!(acl.permits("good.org"));
        assert!(!acl.permits("bad.org"));
        assert!(acl.allow_ip_literals);
    }

    #[test]
    fn changes_add_remove_and_sort() {
        let current = ServerAcl {
            allow: vec!["b.org".into(), "a.org".into()],
            deny: vec!["x.org".into()],
            allow_ip_literals: false,
        };
        let acl = apply_change(
            Some(&current),
            &change(&["c.org", "a.org"], &["w.org"], &["b.org"], &["x.org"]),
        );
        assert_eq!(acl.allow, ["a.org", "c.org"]);
        assert_eq!(acl.deny, ["w.org"]);
        assert!(!acl.allow_ip_literals);
    }

    #[test]
    fn removing_wins_over_adding_and_nothing_is_listed_twice() {
        let current = ServerAcl {
            allow: vec!["a.org".into(), "a.org".into()],
            deny: Vec::new(),
            allow_ip_literals: true,
        };
        let acl = apply_change(
            Some(&current),
            &change(&[], &["b.org", "b.org", "c.org"], &[], &["c.org", "no.org"]),
        );
        assert_eq!(acl.allow, ["a.org"]);
        assert_eq!(acl.deny, ["b.org"]);
    }

    #[test]
    fn a_list_that_cannot_be_read_is_not_a_missing_one() {
        use serde_json::json;
        assert_eq!(from_content(&Value::Null).unwrap(), None);
        assert_eq!(from_content(&json!({})).unwrap(), None);
        let acl = from_content(&json!({ "deny": ["evil.example"] })).unwrap();
        assert_eq!(acl.unwrap().deny, ["evil.example"]);
        assert!(from_content(&json!({ "deny": "evil.example" })).is_err());
    }

    #[test]
    fn the_own_server_may_not_be_locked_out() {
        let acl = ServerAcl {
            allow: vec!["a.org".into()],
            deny: Vec::new(),
            allow_ip_literals: true,
        };
        assert!(check(&acl, "a.org").is_ok());
        assert_eq!(
            check(&acl, "mine.org").unwrap_err(),
            "That would block your own server, mine.org. Nothing was changed."
        );
        let acl = ServerAcl {
            allow: vec!["*".into()],
            deny: vec!["mine.*".into()],
            allow_ip_literals: true,
        };
        assert!(check(&acl, "mine.org").is_err());
        let empty = apply_change(Some(&acl), &change(&[], &[], &["*"], &[]));
        assert!(empty.allow.is_empty());
        assert!(check(&empty, "other.org").is_err());
    }

    #[test]
    fn the_list_reads_aloud() {
        assert_eq!(
            ServerAcl::open().summary(),
            "Allowed servers: *. Denied servers: none."
        );
    }
}
