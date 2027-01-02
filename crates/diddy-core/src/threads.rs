//! Unread state per thread and the list of a room's threads: the plain-data
//! side, with the rules as pure functions.
//!
//! The counting itself is the SDK's: its event cache counts the replies and
//! mentions after our `thread_id` read receipt (MSC3771). It knows nothing
//! about other receipts, so [`thread_unread`] corrects it with them.

use std::collections::HashMap;

use crate::message_actions::ThreadReply;
use crate::trust::TrustWarning;

/// The unread replies of one thread.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ThreadUnread {
    /// How many replies are unread. Zero if there are some, but sync did not
    /// deliver them, so nobody counted them.
    pub count: u64,
    /// One of them mentions us.
    pub highlight: bool,
}

/// What the unread threads of a room add up to, for the "Threads" button.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ThreadsUnread {
    /// Threads with unread replies.
    pub threads: usize,
    /// One of them mentions us.
    pub highlight: bool,
}

/// Replies and how many of them mention us.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReplyCounts {
    pub messages: u64,
    pub mentions: u64,
}

/// One reply of a thread, as far as counting needs it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReplyInfo {
    pub timestamp_ms: u64,
    pub is_own: bool,
    pub is_mention: bool,
}

/// What is known about how far one thread has been read.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ThreadReadState {
    /// What the SDK counted after our receipt for this thread.
    pub counted: ReplyCounts,
    /// The newest reply, if any is known.
    pub latest: Option<ReplyInfo>,
    /// Time of the newest event that any receipt of ours covers: the one for
    /// this thread, or an unthreaded one (sent by clients without threads).
    pub read_up_to_ms: Option<u64>,
    /// The replies newer than `read_up_to_ms`, if they could be looked up.
    pub after_read: Option<ReplyCounts>,
}

/// Whether the thread has unread replies, and how many.
pub fn thread_unread(state: ThreadReadState) -> Option<ThreadUnread> {
    if let Some(latest) = state.latest {
        // Replying is reading, and a receipt that covers the newest reply
        // covers everything before it.
        if latest.is_own || state.read_up_to_ms >= Some(latest.timestamp_ms) {
            return None;
        }
    }
    let mut counted = state.counted;
    if let Some(after) = state.after_read {
        // The SDK does not see unthreaded receipts and counts what they
        // cover as well.
        counted.messages = counted.messages.min(after.messages);
        counted.mentions = counted.mentions.min(after.mentions);
    }
    if counted.messages > 0 || counted.mentions > 0 {
        return Some(ThreadUnread {
            count: counted.messages.max(counted.mentions),
            highlight: counted.mentions > 0,
        });
    }
    // Nothing counted, but there is a reply newer than all we have read: sync
    // skipped it, so the SDK never saw it. Without any receipt there is
    // nothing to compare with, and every old thread would look unread.
    let newer = state.latest?.timestamp_ms > state.read_up_to_ms?;
    newer.then(ThreadUnread::default)
}

/// Counts the replies by others that are newer than `after_ms`.
pub fn count_replies_after(
    replies: impl IntoIterator<Item = ReplyInfo>,
    after_ms: u64,
) -> ReplyCounts {
    let mut counts = ReplyCounts::default();
    for reply in replies {
        if reply.is_own || reply.timestamp_ms <= after_ms {
            continue;
        }
        counts.messages += 1;
        counts.mentions += u64::from(reply.is_mention);
    }
    counts
}

/// Adds up the unread threads of a room.
pub fn total_unread<'a>(unread: impl IntoIterator<Item = &'a ThreadUnread>) -> ThreadsUnread {
    unread
        .into_iter()
        .fold(ThreadsUnread::default(), |total, thread| ThreadsUnread {
            threads: total.threads + 1,
            highlight: total.highlight || thread.highlight,
        })
}

/// One event of a room as the SDK's count for its badge sees it. The SDK counts
/// thread replies too, and moves that count forward only for our own events
/// and for receipts that are unthreaded or for the main timeline, not for the
/// receipts threads are read with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BadgeEvent {
    /// An unthreaded or main-timeline receipt of ours points at it.
    pub is_receipt_target: bool,
    pub is_own: bool,
    /// It can add to the badge: a message or a notification, not an edit, a
    /// reaction or a redacted message.
    pub counts: bool,
    /// For a thread reply, whether the receipt of its thread covers it;
    /// `None` in the main timeline.
    pub reply_read: Option<bool>,
}

impl BadgeEvent {
    /// The room has been read up to here.
    pub fn is_read_position(self) -> bool {
        self.is_receipt_target || self.is_own
    }

    /// Nothing older can change what [`catch_up_target`] finds: this is the
    /// read position, or a message of the main timeline that is unread.
    pub fn ends_catch_up(self) -> bool {
        self.is_read_position() || (self.counts && self.reply_read.is_none())
    }
}

/// Where an unthreaded receipt has to go so that the badge of a room that has
/// been read entirely goes away: the position, from the newest event, of the
/// newest reply that is still counted. `None` if there is nothing to clear, or
/// something is unread.
///
/// The events need not go further back than the first one that
/// [`BadgeEvent::ends_catch_up`], and those that neither count nor are the
/// read position may be left out. If the read position is not among them,
/// nothing is known about what lies before, so nothing is sent.
pub fn catch_up_target(newest_first: impl IntoIterator<Item = BadgeEvent>) -> Option<usize> {
    let mut target = None;
    for (position, event) in newest_first.into_iter().enumerate() {
        if event.is_read_position() {
            return target;
        }
        if !event.counts {
            continue;
        }
        if event.reply_read != Some(true) {
            return None;
        }
        target.get_or_insert(position);
    }
    None
}

/// One row of the thread list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThreadListEntry {
    pub root_event_id: String,
    /// Display name of whoever started the thread.
    pub root_sender: String,
    pub root_sender_id: String,
    /// Short plain text of the first message.
    pub root_snippet: String,
    /// Why the encryption of the first message does not vouch for it.
    pub root_trust: Option<TrustWarning>,
    /// Replies in the thread, not counting the root.
    pub reply_count: u32,
    pub latest: Option<ThreadReply>,
    /// The same as `root_trust`, for the latest reply.
    pub latest_trust: Option<TrustWarning>,
    /// Who wrote the latest reply.
    pub latest_sender_id: Option<String>,
    /// Time of the latest reply, or of the root if there is none.
    pub last_activity_ms: u64,
    pub unread: Option<ThreadUnread>,
}

/// Unread threads first; within each group the most recently active.
pub fn sort_threads(threads: &mut [ThreadListEntry]) {
    threads.sort_by(|a, b| {
        (b.unread.is_some(), b.last_activity_ms)
            .cmp(&(a.unread.is_some(), a.last_activity_ms))
            .then_with(|| a.root_event_id.cmp(&b.root_event_id))
    });
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum ThreadListState {
    #[default]
    Loading,
    Ready {
        /// The server has older threads, see `Core::load_more_threads`.
        has_more: bool,
    },
    /// Why the list could not be loaded. `Core::load_more_threads` retries.
    Failed(String),
}

/// The threads of an open room.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RoomThreads {
    /// The threads with unread replies, by the event id of their root. Covers
    /// every thread seen in the timeline, not only those in `list`.
    pub unread: HashMap<String, ThreadUnread>,
    /// The threads loaded so far, in display order.
    pub list: Vec<ThreadListEntry>,
    pub list_state: ThreadListState,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply(timestamp_ms: u64) -> ReplyInfo {
        ReplyInfo {
            timestamp_ms,
            is_own: false,
            is_mention: false,
        }
    }

    fn counts(messages: u64, mentions: u64) -> ReplyCounts {
        ReplyCounts { messages, mentions }
    }

    fn unread(count: u64, highlight: bool) -> Option<ThreadUnread> {
        Some(ThreadUnread { count, highlight })
    }

    #[test]
    fn counted_replies_are_unread() {
        let state = ThreadReadState {
            counted: counts(3, 0),
            latest: Some(reply(50)),
            ..Default::default()
        };
        assert_eq!(thread_unread(state), unread(3, false));
    }

    #[test]
    fn a_mention_highlights_the_thread() {
        let state = ThreadReadState {
            counted: counts(3, 1),
            latest: Some(reply(50)),
            ..Default::default()
        };
        assert_eq!(thread_unread(state), unread(3, true));
    }

    #[test]
    fn counts_stand_on_their_own_without_a_known_reply() {
        let state = ThreadReadState {
            counted: counts(2, 0),
            ..Default::default()
        };
        assert_eq!(thread_unread(state), unread(2, false));
        assert_eq!(thread_unread(ThreadReadState::default()), None);
    }

    #[test]
    fn a_receipt_on_the_latest_reply_clears_the_thread() {
        // The SDK has not caught up, or never saw the unthreaded receipt.
        for read_up_to in [50, 60] {
            let state = ThreadReadState {
                counted: counts(3, 1),
                latest: Some(reply(50)),
                read_up_to_ms: Some(read_up_to),
                ..Default::default()
            };
            assert_eq!(thread_unread(state), None);
        }
    }

    #[test]
    fn an_own_latest_reply_means_read() {
        let state = ThreadReadState {
            counted: counts(1, 0),
            latest: Some(ReplyInfo {
                is_own: true,
                ..reply(50)
            }),
            ..Default::default()
        };
        assert_eq!(thread_unread(state), None);
    }

    #[test]
    fn replies_covered_by_a_receipt_are_not_counted_again() {
        let state = ThreadReadState {
            counted: counts(5, 2),
            latest: Some(reply(50)),
            read_up_to_ms: Some(40),
            after_read: Some(counts(1, 0)),
        };
        assert_eq!(thread_unread(state), unread(1, false));
    }

    #[test]
    fn a_reply_the_sdk_never_saw_is_unread_without_a_count() {
        let state = ThreadReadState {
            latest: Some(reply(50)),
            read_up_to_ms: Some(40),
            after_read: Some(counts(0, 0)),
            ..Default::default()
        };
        assert_eq!(thread_unread(state), unread(0, false));
    }

    #[test]
    fn without_receipts_nothing_is_guessed() {
        let state = ThreadReadState {
            latest: Some(reply(50)),
            ..Default::default()
        };
        assert_eq!(thread_unread(state), None);
    }

    #[test]
    fn only_newer_replies_by_others_are_counted() {
        let replies = [
            reply(10),
            reply(30),
            ReplyInfo {
                is_mention: true,
                ..reply(40)
            },
            ReplyInfo {
                is_own: true,
                is_mention: true,
                ..reply(50)
            },
        ];
        assert_eq!(count_replies_after(replies, 20), counts(2, 1));
        // The receipt's own event is read.
        assert_eq!(count_replies_after(replies, 40), counts(0, 0));
        assert_eq!(count_replies_after(replies, 0), counts(3, 1));
    }

    #[test]
    fn room_total_counts_threads_and_keeps_a_highlight() {
        assert_eq!(total_unread(&[]), ThreadsUnread::default());
        let threads = [
            ThreadUnread {
                count: 7,
                highlight: false,
            },
            ThreadUnread {
                count: 0,
                highlight: true,
            },
        ];
        assert_eq!(
            total_unread(&threads),
            ThreadsUnread {
                threads: 2,
                highlight: true
            }
        );
        assert!(!total_unread(&threads[..1]).highlight);
    }

    const MESSAGE: BadgeEvent = BadgeEvent {
        is_receipt_target: false,
        is_own: false,
        counts: true,
        reply_read: None,
    };
    const READ_UP_TO: BadgeEvent = BadgeEvent {
        is_receipt_target: true,
        ..MESSAGE
    };
    const READ_REPLY: BadgeEvent = BadgeEvent {
        reply_read: Some(true),
        ..MESSAGE
    };
    const UNREAD_REPLY: BadgeEvent = BadgeEvent {
        reply_read: Some(false),
        ..MESSAGE
    };
    const REACTION: BadgeEvent = BadgeEvent {
        counts: false,
        ..MESSAGE
    };

    const OWN: BadgeEvent = BadgeEvent {
        is_own: true,
        ..MESSAGE
    };

    #[test]
    fn read_replies_after_the_read_position_need_an_unthreaded_receipt() {
        let events = [REACTION, READ_REPLY, OWN, UNREAD_REPLY];
        assert_eq!(catch_up_target(events), Some(1));
        assert_eq!(
            catch_up_target([READ_REPLY, READ_REPLY, READ_UP_TO]),
            Some(0)
        );
    }

    #[test]
    fn nothing_is_sent_while_something_is_unread() {
        assert_eq!(catch_up_target([UNREAD_REPLY, READ_UP_TO]), None);
        assert_eq!(
            catch_up_target([READ_REPLY, UNREAD_REPLY, READ_UP_TO]),
            None
        );
        // The main timeline is not read yet.
        assert_eq!(catch_up_target([READ_REPLY, MESSAGE, READ_UP_TO]), None);
        assert_eq!(catch_up_target([MESSAGE, READ_REPLY, READ_UP_TO]), None);
    }

    #[test]
    fn rooms_without_replies_after_the_read_position_are_left_alone() {
        assert_eq!(catch_up_target([READ_UP_TO]), None);
        assert_eq!(catch_up_target([REACTION, READ_UP_TO, READ_REPLY]), None);
    }

    #[test]
    fn an_unknown_read_position_sends_nothing() {
        // Older messages that were never loaded may be unread.
        assert_eq!(catch_up_target([READ_REPLY, READ_REPLY]), None);
    }

    #[test]
    fn stopping_early_and_leaving_events_out_changes_nothing() {
        let kinds = [MESSAGE, READ_UP_TO, OWN, READ_REPLY, UNREAD_REPLY, REACTION];
        // Every order of four events.
        for code in 0..kinds.len().pow(4) {
            let events: Vec<_> = (0..4)
                .map(|place| kinds[code / kinds.len().pow(place) % kinds.len()])
                .collect();
            let mut kept = Vec::new();
            for (position, event) in events.iter().enumerate() {
                if event.counts || event.is_read_position() {
                    kept.push(position);
                }
                if event.ends_catch_up() {
                    break;
                }
            }
            let shortened = catch_up_target(kept.iter().map(|&position| events[position]))
                .map(|position| kept[position]);
            assert_eq!(
                shortened,
                catch_up_target(events.iter().copied()),
                "{events:?}"
            );
        }
    }

    #[test]
    fn events_are_read_back_to_the_first_that_settles_it() {
        for event in [MESSAGE, READ_UP_TO, OWN] {
            assert!(event.ends_catch_up(), "{event:?}");
        }
        for event in [REACTION, READ_REPLY, UNREAD_REPLY] {
            assert!(!event.ends_catch_up(), "{event:?}");
        }
    }

    fn entry(id: &str, last_activity_ms: u64, is_unread: bool) -> ThreadListEntry {
        ThreadListEntry {
            root_event_id: id.into(),
            root_sender: String::new(),
            root_sender_id: String::new(),
            latest_sender_id: None,
            root_snippet: String::new(),
            root_trust: None,
            reply_count: 1,
            latest: None,
            latest_trust: None,
            last_activity_ms,
            unread: is_unread.then(ThreadUnread::default),
        }
    }

    #[test]
    fn unread_threads_come_first_then_the_most_recent() {
        let mut threads = [
            entry("read-new", 90, false),
            entry("unread-old", 10, true),
            entry("read-old", 20, false),
            entry("unread-new", 50, true),
        ];
        sort_threads(&mut threads);
        let order: Vec<_> = threads.iter().map(|t| t.root_event_id.as_str()).collect();
        assert_eq!(order, ["unread-new", "unread-old", "read-new", "read-old"]);
    }

    #[test]
    fn equally_recent_threads_have_a_stable_order() {
        let mut threads = [entry("b", 1, false), entry("a", 1, false)];
        sort_threads(&mut threads);
        assert_eq!(threads[0].root_event_id, "a");
    }
}
