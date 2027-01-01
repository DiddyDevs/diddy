use std::collections::HashMap;

use diddy_core::{ReadMark, ReadThread, RoomSummary};

/// What the notification of a room says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum About {
    Message {
        event_id: String,
        /// The thread it is in; `None` for the main timeline.
        thread_root: Option<String>,
        sent_ts_ms: u64,
        /// A mention or keyword.
        highlight: bool,
    },
    /// Someone is calling.
    Call,
}

/// Whether `mark` shows that the user has seen what the notification is about.
pub fn seen(about: &About, mark: &ReadMark) -> bool {
    // Reading the room does not end a call.
    let About::Message {
        event_id,
        thread_root,
        sent_ts_ms,
        ..
    } = about
    else {
        return false;
    };
    match mark {
        ReadMark::Receipt {
            event_id: read,
            thread,
            ts_ms,
        } => {
            // The receipt of this very message, or a later one that covers
            // the part of the room it is in.
            let covers = match thread {
                ReadThread::All => true,
                ReadThread::Main => thread_root.is_none(),
                ReadThread::Thread(root) => thread_root.as_ref() == Some(root),
            };
            read == event_id || (covers && ts_ms.is_some_and(|ts| ts >= *sent_ts_ms))
        }
        // An answer in the same place, written afterwards.
        ReadMark::Reply {
            thread_root: replied_in,
            ts_ms,
        } => replied_in == thread_root && ts_ms >= sent_ts_ms,
    }
}

/// The rooms that had something unread and now have nothing: read, wherever
/// that happened. A room that never showed as unread is left out, as its
/// count may not have arrived yet.
pub fn newly_read<'a>(before: &[RoomSummary], after: &'a [RoomSummary]) -> Vec<&'a str> {
    let unread = |room: &RoomSummary| room.unread_notifications > 0 || room.unread_highlights > 0;
    let were_unread: std::collections::HashSet<&str> = before
        .iter()
        .filter(|room| unread(room))
        .map(|room| room.id.as_str())
        .collect();
    after
        .iter()
        .filter(|room| !unread(room) && were_unread.contains(room.id.as_str()))
        .map(|room| room.id.as_str())
        .collect()
}

/// What the notifications that were shown are about, by their tag. There is
/// one per room: a newer one replaces it.
#[derive(Default)]
pub struct Notified(HashMap<String, About>);

impl Notified {
    pub fn note(&mut self, tag: String, about: About) {
        self.0.insert(tag, about);
    }

    /// A message notification. Without an event it is a notice of Diddy's
    /// own (such as a scheduled message that failed), which stays.
    pub fn note_message(
        &mut self,
        tag: String,
        event_id: String,
        thread_root: Option<String>,
        sent_ts_ms: u64,
        highlight: bool,
    ) {
        if event_id.is_empty() {
            self.0.remove(&tag);
        } else {
            self.note(
                tag,
                About::Message {
                    event_id,
                    thread_root,
                    sent_ts_ms,
                    highlight,
                },
            );
        }
    }

    /// The message a click on the notification of `tag` leads to: that of a mention or keyword.
    /// Every other notification leads to the end of its room, where its newest message is.
    pub fn target(&self, tag: &str) -> Option<&str> {
        match self.0.get(tag)? {
            About::Message {
                event_id,
                highlight: true,
                ..
            } => Some(event_id),
            _ => None,
        }
    }

    /// Messages and calls belonging to the session that ended.
    pub fn drain_account(&mut self, account_id: &str) -> impl Iterator<Item = String> {
        self.0
            .extract_if(move |tag, _| crate::desktop::parse_tag(tag).0 == Some(account_id))
            .map(|(tag, _)| tag)
    }

    /// Whether to take the notification back because of `mark`. It is then
    /// forgotten, so that happens once.
    pub fn take_seen(&mut self, tag: &str, mark: &ReadMark) -> bool {
        self.take(tag, |about| seen(about, mark))
    }

    /// Whether to take the notification back because its room has been read.
    pub fn take_read(&mut self, tag: &str) -> bool {
        self.take(tag, |about| matches!(about, About::Message { .. }))
    }

    /// Whether to take the notification back because the call is over:
    /// answered, declined or hung up.
    pub fn take_ended_call(&mut self, tag: &str) -> bool {
        self.take(tag, |about| *about == About::Call)
    }

    fn take(&mut self, tag: &str, wanted: impl FnOnce(&About) -> bool) -> bool {
        let take = self.0.get(tag).is_some_and(wanted);
        if take {
            self.0.remove(tag);
        }
        take
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(thread: Option<&str>) -> About {
        About::Message {
            event_id: "$new".into(),
            thread_root: thread.map(str::to_owned),
            sent_ts_ms: 100,
            highlight: false,
        }
    }

    fn receipt(event: &str, thread: ReadThread, ts: Option<u64>) -> ReadMark {
        ReadMark::Receipt {
            event_id: event.into(),
            thread,
            ts_ms: ts,
        }
    }

    fn reply(thread: Option<&str>, ts: u64) -> ReadMark {
        ReadMark::Reply {
            thread_root: thread.map(str::to_owned),
            ts_ms: ts,
        }
    }

    fn thread(root: &str) -> ReadThread {
        ReadThread::Thread(root.into())
    }

    #[test]
    fn a_click_leads_to_the_message_of_a_mention_only() {
        let mut notified = Notified::default();
        assert_eq!(notified.target("a"), None);
        notified.note_message("a".into(), "$mention".into(), None, 100, true);
        assert_eq!(notified.target("a"), Some("$mention"));
        // Replaced by a plain message, as its notification was.
        notified.note_message("a".into(), "$plain".into(), None, 200, false);
        assert_eq!(notified.target("a"), None);
        notified.note("a".into(), About::Call);
        assert_eq!(notified.target("a"), None);
    }

    #[test]
    fn the_receipt_of_the_message_counts_whatever_else_it_says() {
        let mark = receipt("$new", ReadThread::Main, None);
        assert!(seen(&message(None), &mark));
        assert!(seen(&message(Some("$root")), &mark));
    }

    #[test]
    fn a_later_receipt_counts_for_the_part_of_the_room_it_covers() {
        let main = message(None);
        let threaded = message(Some("$root"));
        let all = receipt("$other", ReadThread::All, Some(150));
        assert!(seen(&main, &all));
        assert!(seen(&threaded, &all));
        let in_main = receipt("$other", ReadThread::Main, Some(150));
        assert!(seen(&main, &in_main));
        assert!(!seen(&threaded, &in_main));
        let in_thread = receipt("$other", thread("$root"), Some(150));
        assert!(!seen(&main, &in_thread));
        assert!(seen(&threaded, &in_thread));
        assert!(!seen(&threaded, &receipt("$x", thread("$else"), Some(150))));
    }

    #[test]
    fn an_older_or_undated_receipt_of_something_else_does_not_count() {
        let all = |ts| receipt("$old", ReadThread::All, ts);
        assert!(!seen(&message(None), &all(Some(99))));
        assert!(!seen(&message(None), &all(None)));
        assert!(seen(&message(None), &all(Some(100))));
    }

    #[test]
    fn a_reply_counts_in_the_same_place_and_afterwards() {
        assert!(seen(&message(None), &reply(None, 150)));
        assert!(seen(&message(Some("$root")), &reply(Some("$root"), 150)));
        assert!(!seen(&message(None), &reply(Some("$root"), 150)));
        assert!(!seen(&message(Some("$root")), &reply(None, 150)));
        assert!(!seen(&message(Some("$root")), &reply(Some("$else"), 150)));
        assert!(!seen(&message(None), &reply(None, 99)));
    }

    #[test]
    fn reading_does_not_withdraw_a_call() {
        assert!(!seen(&About::Call, &reply(None, u64::MAX)));
        assert!(!seen(
            &About::Call,
            &receipt("$new", ReadThread::All, Some(u64::MAX))
        ));
    }

    #[test]
    fn rooms_are_newly_read_when_their_count_drops_to_nothing() {
        let room = |id: &str, notifications, highlights| RoomSummary {
            id: id.into(),
            unread_notifications: notifications,
            unread_highlights: highlights,
            ..Default::default()
        };
        let before = [
            room("read", 3, 1),
            room("still", 3, 0),
            room("mention", 0, 1),
            room("quiet", 0, 0),
        ];
        let after = [
            room("read", 0, 0),
            room("still", 1, 0),
            room("mention", 0, 0),
            room("quiet", 0, 0),
            room("new", 0, 0),
        ];
        assert_eq!(newly_read(&before, &after), ["read", "mention"]);
        assert!(newly_read(&[], &after).is_empty());
    }

    #[test]
    fn ending_a_session_only_drains_that_accounts_messages_and_calls_once() {
        use crate::desktop::notification_tag;

        let mut notified = Notified::default();
        for account in ["a", "ab"] {
            notified.note(notification_tag(account, "!shared"), message(None));
            notified.note(notification_tag(account, "!call"), About::Call);
        }

        let mut tags: Vec<_> = notified.drain_account("a").collect();
        tags.sort();
        assert_eq!(tags, ["a/!call", "a/!shared"]);
        assert_eq!(notified.drain_account("a").count(), 0);
        assert!(notified.take_read("ab/!shared"));
        assert!(notified.take_ended_call("ab/!call"));
    }

    #[test]
    fn a_notification_is_taken_back_once() {
        let mut notified = Notified::default();
        notified.note("a".into(), message(None));
        assert!(!notified.take_ended_call("a"));
        assert!(!notified.take_seen("b", &reply(None, 200)));
        assert!(notified.take_seen("a", &reply(None, 200)));
        assert!(!notified.take_read("a"));

        notified.note("a".into(), About::Call);
        assert!(!notified.take_read("a"));
        assert!(notified.take_ended_call("a"));
    }

    #[test]
    fn a_replaced_notification_counts_by_what_it_says_now() {
        let mut notified = Notified::default();
        notified.note("a".into(), About::Call);
        // A message arrives during the call: the call ending leaves it.
        notified.note_message("a".into(), "$new".into(), None, 100, false);
        assert!(!notified.take_ended_call("a"));
        // A notice of Diddy's own replaces it, and reading does not take
        // that back.
        notified.note_message("a".into(), String::new(), None, 0, false);
        assert!(!notified.take_read("a"));
    }
}
