//! Rules for kicking, banning, inviting in bulk and deleting a person's
//! messages: what a run reports, and which events a bulk delete picks. The
//! requests are in `service/moderation.rs`.

use diddy_i18n::{t, tn};

/// What is done to each person.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModerationAction {
    Invite,
    /// Takes back an invite.
    Disinvite,
    Kick,
    Ban,
    Unban,
}

impl ModerationAction {
    /// "Banned @a:x.org.": it was done to one person.
    fn done_one(self, user: &str) -> String {
        match self {
            Self::Invite => t!("Invited {{user}}.", user = user),
            Self::Disinvite => t!("Disinvited {{user}}.", user = user),
            Self::Kick => t!("Kicked {{user}}.", user = user),
            Self::Ban => t!("Banned {{user}}.", user = user),
            Self::Unban => t!("Unbanned {{user}}.", user = user),
        }
    }

    /// "Banned 2 people."
    fn done_many(self, count: usize) -> String {
        match self {
            Self::Invite => tn!(
                "Invited {{count}} person.",
                "Invited {{count}} people.",
                count
            ),
            Self::Disinvite => tn!(
                "Disinvited {{count}} person.",
                "Disinvited {{count}} people.",
                count
            ),
            Self::Kick => tn!(
                "Kicked {{count}} person.",
                "Kicked {{count}} people.",
                count
            ),
            Self::Ban => tn!(
                "Banned {{count}} person.",
                "Banned {{count}} people.",
                count
            ),
            Self::Unban => tn!(
                "Unbanned {{count}} person.",
                "Unbanned {{count}} people.",
                count
            ),
        }
    }

    /// "Could not ban @a:x.org: …", with the reason as it is.
    fn refused(self, user: &str, reason: &str) -> String {
        match self {
            Self::Invite => t!(
                "Could not invite {{user}}: {{reason}}",
                user = user,
                reason = reason
            ),
            Self::Disinvite => t!(
                "Could not disinvite {{user}}: {{reason}}",
                user = user,
                reason = reason
            ),
            Self::Kick => t!(
                "Could not kick {{user}}: {{reason}}",
                user = user,
                reason = reason
            ),
            Self::Ban => t!(
                "Could not ban {{user}}: {{reason}}",
                user = user,
                reason = reason
            ),
            Self::Unban => t!(
                "Could not unban {{user}}: {{reason}}",
                user = user,
                reason = reason
            ),
        }
    }

    /// There was nobody to do it to.
    fn nobody(self) -> &'static str {
        match self {
            Self::Invite => t!("Nobody to invite."),
            Self::Disinvite => t!("Nobody to disinvite."),
            Self::Kick => t!("Nobody to kick."),
            Self::Ban => t!("Nobody to ban."),
            Self::Unban => t!("Nobody to unban."),
        }
    }
}

/// What a run did, person by person.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ModerationReport {
    pub done: Vec<String>,
    /// Who it did not work for, with the reason.
    pub failed: Vec<(String, String)>,
}

impl ModerationReport {
    /// The line to show: `Banned @a:x.org.`, `Kicked 3 people. Could not kick …`.
    pub fn summary(&self, action: ModerationAction) -> String {
        let mut lines = Vec::new();
        match self.done.as_slice() {
            [] => {}
            [one] => lines.push(action.done_one(one)),
            many => lines.push(action.done_many(many.len())),
        }
        for (user, reason) in &self.failed {
            let mut line = action.refused(user, reason);
            if !reason.ends_with(['.', '!', '?']) {
                line.push('.');
            }
            lines.push(line);
        }
        if lines.is_empty() {
            action.nobody().to_owned()
        } else {
            lines.join(" ")
        }
    }
}

/// An event of the room's history, as far as a bulk delete needs it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PastEvent {
    pub event_id: String,
    pub sender: String,
    /// Milliseconds since the Unix epoch.
    pub timestamp: u64,
    pub event_type: String,
    pub is_state: bool,
    pub is_redacted: bool,
}

/// Which events `/delete` removes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RedactFilter {
    pub users: Vec<String>,
    /// Events before this are left alone.
    pub since: u64,
    /// Empty: every kind of message.
    pub event_types: Vec<String>,
}

impl RedactFilter {
    fn picks(&self, event: &PastEvent) -> bool {
        // A person's membership and the like are not their messages, and
        // taking them away breaks the room.
        !event.is_state
            && !event.is_redacted
            && event.timestamp >= self.since
            && self.users.contains(&event.sender)
            && (self.event_types.is_empty() || self.event_types.contains(&event.event_type))
    }
}

/// The events of one page of history to delete, and whether the page reached
/// back before `since`, so the walk can stop.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Selection {
    pub event_ids: Vec<String>,
    pub reached_start: bool,
}

pub fn select_for_redaction(events: &[PastEvent], filter: &RedactFilter) -> Selection {
    Selection {
        event_ids: events
            .iter()
            .filter(|event| filter.picks(event))
            .map(|event| event.event_id.clone())
            .collect(),
        reached_start: events.iter().any(|event| event.timestamp < filter.since),
    }
}

/// Pages and events a `/delete` looks through at most.
pub const MAX_REDACT_PAGES: usize = 200;
pub const REDACT_PAGE_SIZE: u32 = 100;

/// The line to show once a bulk delete is over.
pub fn redaction_summary(deleted: usize, failed: usize, incomplete: bool) -> String {
    let mut text = match deleted {
        0 => t!("No messages to delete.").to_owned(),
        count => tn!(
            "Deleted {{count}} message.",
            "Deleted {{count}} messages.",
            count
        ),
    };
    if failed > 0 {
        text.push(' ');
        text.push_str(&tn!(
            "{{count}} could not be deleted.",
            "{{count}} could not be deleted.",
            failed
        ));
    }
    if incomplete {
        text.push(' ');
        text.push_str(t!(
            "The room is too long to look through everything; run it again."
        ));
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(id: &str, sender: &str, timestamp: u64) -> PastEvent {
        PastEvent {
            event_id: id.into(),
            sender: sender.into(),
            timestamp,
            event_type: "m.room.message".into(),
            is_state: false,
            is_redacted: false,
        }
    }

    fn filter() -> RedactFilter {
        RedactFilter {
            users: vec!["@a:x.org".into()],
            since: 100,
            event_types: Vec::new(),
        }
    }

    #[test]
    fn summaries_name_one_person_and_count_several() {
        let report = ModerationReport {
            done: vec!["@a:x.org".into()],
            failed: Vec::new(),
        };
        assert_eq!(report.summary(ModerationAction::Ban), "Banned @a:x.org.");
        let report = ModerationReport {
            done: vec!["@a:x.org".into(), "@b:x.org".into()],
            failed: vec![("@c:x.org".into(), "You are not allowed.".into())],
        };
        assert_eq!(
            report.summary(ModerationAction::Kick),
            "Kicked 2 people. Could not kick @c:x.org: You are not allowed."
        );
        let report = ModerationReport {
            done: Vec::new(),
            failed: vec![("@c:x.org".into(), "no power".into())],
        };
        assert_eq!(
            report.summary(ModerationAction::Unban),
            "Could not unban @c:x.org: no power."
        );
        assert_eq!(
            ModerationReport::default().summary(ModerationAction::Kick),
            "Nobody to kick."
        );
    }

    #[test]
    fn only_the_wanted_recent_messages_are_picked() {
        let mut state = event("$state", "@a:x.org", 200);
        state.is_state = true;
        let mut gone = event("$gone", "@a:x.org", 200);
        gone.is_redacted = true;
        let events = [
            event("$new", "@a:x.org", 300),
            event("$other", "@b:x.org", 300),
            state,
            gone,
            event("$edge", "@a:x.org", 100),
            event("$old", "@a:x.org", 99),
        ];
        let selection = select_for_redaction(&events, &filter());
        assert_eq!(selection.event_ids, ["$new", "$edge"]);
        assert!(selection.reached_start);
    }

    #[test]
    fn a_page_in_the_span_does_not_stop_the_walk() {
        let events = [event("$new", "@a:x.org", 300)];
        let selection = select_for_redaction(&events, &filter());
        assert_eq!(selection.event_ids, ["$new"]);
        assert!(!selection.reached_start);
    }

    #[test]
    fn event_types_narrow_the_pick() {
        let mut sticker = event("$sticker", "@a:x.org", 300);
        sticker.event_type = "m.sticker".into();
        let events = [event("$text", "@a:x.org", 300), sticker];
        let filter = RedactFilter {
            event_types: vec!["m.sticker".into()],
            ..filter()
        };
        assert_eq!(
            select_for_redaction(&events, &filter).event_ids,
            ["$sticker"]
        );
    }

    #[test]
    fn deletion_summaries() {
        assert_eq!(redaction_summary(0, 0, false), "No messages to delete.");
        assert_eq!(redaction_summary(1, 0, false), "Deleted 1 message.");
        assert_eq!(
            redaction_summary(5, 2, true),
            "Deleted 5 messages. 2 could not be deleted. The room is too long to look through everything; run it again."
        );
    }
}
