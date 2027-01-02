//! Rooms count as read as soon as they are read here. The receipt goes out a moment later, and
//! the counts go down only when sync has brought it back.
//!
//! Until then the counts of the moment the room was read are a baseline: the badge shows what is
//! above it, so a message that arrives meanwhile counts.

use std::collections::HashMap;

use matrix_sdk::Room;
use matrix_sdk::deserialized_responses::TimelineEvent;
use matrix_sdk::ruma::{EventId, OwnedEventId, OwnedRoomId, RoomId};

use super::{ClientCounts, ServerCounts, server_counts};

/// The most superseded reads kept per room, see [`Earlier`].
const KEPT_EARLIER: usize = 8;

/// How often [`counts_at`] looks again when the counts change meanwhile.
const LOOKS: usize = 3;

/// Everything a room's badge is made of, as the SDK has it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RoomCounts {
    pub server: ServerCounts,
    pub client: ClientCounts,
    /// The event our receipt is at. The client counts what comes after it.
    pub counted_from: Option<OwnedEventId>,
}

impl RoomCounts {
    pub(crate) fn of(room: &Room) -> Self {
        // From one look: the counts belong to the receipt.
        let receipts = room.read_receipts();
        Self {
            server: server_counts(room),
            client: ClientCounts {
                notifications: receipts.num_notifications,
                mentions: receipts.num_mentions,
            },
            counted_from: receipts.latest_active.map(|receipt| receipt.event_id),
        }
    }
}

impl ServerCounts {
    fn without(self, read: Self) -> Self {
        Self {
            notifications: self.notifications.saturating_sub(read.notifications),
            highlights: self.highlights.saturating_sub(read.highlights),
        }
    }

    fn is_below(self, read: Self) -> bool {
        self.notifications < read.notifications || self.highlights < read.highlights
    }
}

impl ClientCounts {
    pub(crate) const NONE: Self = Self {
        notifications: 0,
        mentions: 0,
    };

    fn without(self, read: Self) -> Self {
        Self {
            notifications: self.notifications.saturating_sub(read.notifications),
            mentions: self.mentions.saturating_sub(read.mentions),
        }
    }

    fn is_below(self, read: Self) -> bool {
        self.notifications < read.notifications || self.mentions < read.mentions
    }

    /// Counts `event` the way the SDK does.
    fn add(&mut self, event: &TimelineEvent) {
        let redacted = event
            .raw()
            .get_field::<serde_json::Value>("unsigned")
            .ok()
            .flatten()
            .is_some_and(|unsigned| unsigned.get("redacted_because").is_some());
        let Some(actions) = event.push_actions().filter(|_| !redacted) else {
            return;
        };
        self.notifications += u64::from(actions.iter().any(|action| action.should_notify()));
        self.mentions += u64::from(actions.iter().any(|action| action.is_highlight()));
    }
}

/// The counts of a room, and how much of them came after `target`. `None` if the SDK does not
/// have the event at hand.
pub(crate) async fn counts_at(room: &Room, target: &EventId) -> Option<(RoomCounts, ClientCounts)> {
    let client = room.client();
    let (cache, _drop_handles) = client.event_cache()?.room(room.room_id()).await.ok()?;
    for _ in 0..LOOKS {
        let counts = RoomCounts::of(room);
        let mut unseen = ClientCounts::NONE;
        cache
            .rfind_map_event_in_memory_by(|event| {
                if event.event_id() == Some(target) {
                    return Some(());
                }
                unseen.add(event);
                None
            })
            .await
            .ok()??;
        // A message that came in between would be in one of the two only.
        if RoomCounts::of(room) == counts {
            return Some((counts, unseen));
        }
    }
    None
}

/// The newest event of a room that a receipt can go to. Needs no timeline: building one reads
/// the sender and the receipts of each message.
pub(crate) async fn newest_event(room: &Room) -> Option<OwnedEventId> {
    let client = room.client();
    let cached = async {
        let (cache, _drop_handles) = client.event_cache()?.room(room.room_id()).await.ok()?;
        cache
            .rfind_map_event_in_memory_by(|event| event.event_id().map(ToOwned::to_owned))
            .await
            .ok()?
    };
    if let Some(event) = cached.await {
        return Some(event);
    }
    match room.latest_event() {
        matrix_sdk::latest_events::LatestEventValue::Remote(event) => {
            event.event_id().map(ToOwned::to_owned)
        }
        _ => None,
    }
}

/// A read that a newer one took the place of. Its receipt may come back first; the newer one's
/// baseline then covers only what lies between the two.
#[derive(Clone, Debug)]
struct Earlier {
    target: OwnedEventId,
    client: ClientCounts,
}

/// The last read of a room whose receipt is not back yet.
#[derive(Clone, Debug)]
struct Read {
    ticket: u64,
    /// `None` if it was everything, whatever that is once the receipt goes out.
    target: Option<OwnedEventId>,
    /// Where the client counted from when `client` was taken.
    counted_from: Option<OwnedEventId>,
    server: ServerCounts,
    client: ClientCounts,
    earlier: Vec<Earlier>,
}

impl Read {
    /// Takes in what sync has brought since.
    fn settle(&mut self, counts: &RoomCounts) {
        if counts.server.is_below(self.server) {
            self.server = ServerCounts::NONE;
        }
        if self.counted_from != counts.counted_from {
            self.counted_from.clone_from(&counts.counted_from);
            self.receipt_moved();
        } else if counts.client.is_below(self.client) {
            self.client = ClientCounts::NONE;
            self.earlier.clear();
        }
    }

    /// The client counts from another event now: that of an earlier read, or else our own or one
    /// of another device, after which its counts are right as they are.
    fn receipt_moved(&mut self) {
        let at = self.counted_from.as_ref();
        let back = self.earlier.iter().find(|read| Some(&read.target) == at);
        let Some(done) = back.map(|read| read.client) else {
            self.client = ClientCounts::NONE;
            self.earlier.clear();
            return;
        };
        self.client = self.client.without(done);
        for read in &mut self.earlier {
            read.client = read.client.without(done);
        }
        self.earlier
            .retain(|read| read.client != ClientCounts::NONE);
    }

    fn superseded(&mut self, read: Option<OwnedEventId>, client: ClientCounts) {
        // Without a baseline there is nothing to go by when its receipt comes back.
        let Some(target) = read.filter(|_| client != ClientCounts::NONE) else {
            return;
        };
        if self.earlier.len() == KEPT_EARLIER {
            self.earlier.remove(0);
        }
        self.earlier.push(Earlier { target, client });
    }

    fn is_over(&self) -> bool {
        self.server == ServerCounts::NONE && self.client == ClientCounts::NONE
    }
}

/// The rooms that were read here and whose counts do not show it yet.
#[derive(Clone, Debug, Default)]
pub(crate) struct LocalReads {
    rooms: HashMap<OwnedRoomId, Read>,
    last_ticket: u64,
    /// Reads up to this ticket belong to a session that has ended.
    ended: u64,
}

impl LocalReads {
    /// Numbers a read. To be taken when the user reads, as looking up the counts takes a moment
    /// and may end in another order.
    pub(crate) fn ticket(&mut self) -> u64 {
        self.last_ticket += 1;
        self.last_ticket
    }

    /// Counts the room as read up to `target`, `None` for everything. `counts` are its counts now
    /// and `unseen` what of them came after the target.
    pub(crate) fn mark(
        &mut self,
        room_id: &RoomId,
        ticket: u64,
        target: Option<OwnedEventId>,
        counts: &RoomCounts,
        unseen: ClientCounts,
    ) {
        if ticket <= self.ended {
            return;
        }
        self.settle(room_id, counts);
        let client = counts.client.without(unseen);
        let mut read = Read {
            ticket,
            target,
            counted_from: counts.counted_from.clone(),
            server: counts.server.without(ServerCounts {
                notifications: unseen.notifications,
                highlights: unseen.mentions,
            }),
            client,
            earlier: Vec::new(),
        };
        if let Some(last) = self.rooms.get_mut(room_id) {
            if last.ticket > ticket {
                last.superseded(read.target, client);
                return;
            }
            read.earlier = std::mem::take(&mut last.earlier);
            read.superseded(last.target.take(), last.client);
        }
        if read.is_over() {
            self.rooms.remove(room_id);
        } else {
            self.rooms.insert(room_id.to_owned(), read);
        }
    }

    /// The receipt of this read was not sent: the room counts as before, unless it was read again
    /// since.
    pub(crate) fn failed(&mut self, room_id: &RoomId, ticket: u64) {
        self.rooms
            .retain(|room, read| **room != *room_id || read.ticket != ticket);
    }

    /// What of `counts` was not read here.
    pub(crate) fn above(
        &mut self,
        room_id: &RoomId,
        counts: &RoomCounts,
    ) -> (ServerCounts, ClientCounts) {
        self.settle(room_id, counts);
        match self.rooms.get(room_id) {
            Some(read) => (
                counts.server.without(read.server),
                counts.client.without(read.client),
            ),
            None => (counts.server, counts.client),
        }
    }

    fn settle(&mut self, room_id: &RoomId, counts: &RoomCounts) {
        if let Some(read) = self.rooms.get_mut(room_id) {
            read.settle(counts);
            if read.is_over() {
                self.rooms.remove(room_id);
            }
        }
    }

    /// The session has ended. Reads still under way must not count in the next one.
    pub(crate) fn clear(&mut self) {
        self.rooms.clear();
        self.ended = self.last_ticket;
    }
}

#[cfg(test)]
mod spec;

#[cfg(test)]
mod tests {
    use matrix_sdk::ruma::{event_id, room_id};
    use serde_json::json;

    use super::super::{BadgeCounts, select_counts};
    use super::*;

    fn counts(server: (u64, u64), client: (u64, u64), from: Option<&EventId>) -> RoomCounts {
        RoomCounts {
            server: ServerCounts {
                notifications: server.0,
                highlights: server.1,
            },
            client: ClientCounts {
                notifications: client.0,
                mentions: client.1,
            },
            counted_from: from.map(ToOwned::to_owned),
        }
    }

    fn badge(reads: &mut LocalReads, room: &RoomId, counts: &RoomCounts) -> (u64, u64) {
        let (server, client) = reads.above(room, counts);
        let BadgeCounts {
            notifications,
            highlights,
        } = select_counts(false, server, client);
        (notifications, highlights)
    }

    #[test]
    fn a_read_room_shows_only_what_comes_after() {
        let (room, other) = (room_id!("!a:x.org"), room_id!("!b:x.org"));
        let mut reads = LocalReads::default();
        let before = counts((5, 1), (4, 1), None);
        let ticket = reads.ticket();
        reads.mark(room, ticket, None, &before, ClientCounts::NONE);
        assert_eq!(badge(&mut reads, room, &before), (0, 0));
        assert_eq!(badge(&mut reads, other, &before), (5, 1));
        // A mention before the receipt is back.
        let more = counts((6, 2), (5, 2), None);
        assert_eq!(badge(&mut reads, room, &more), (1, 1));
        // The receipt is back: the counts are right again, also if they rise to the old ones.
        let back = counts((1, 1), (1, 1), Some(event_id!("$read")));
        assert_eq!(badge(&mut reads, room, &back), (1, 1));
        assert!(reads.rooms.is_empty());
        assert_eq!(badge(&mut reads, room, &before), (5, 1));
    }

    #[test]
    fn messages_the_user_did_not_see_still_count() {
        let room = room_id!("!a:x.org");
        let mut reads = LocalReads::default();
        let now = counts((3, 1), (3, 1), None);
        let unseen = ClientCounts {
            notifications: 1,
            mentions: 1,
        };
        let ticket = reads.ticket();
        reads.mark(room, ticket, Some(event_id!("$2").into()), &now, unseen);
        assert_eq!(badge(&mut reads, room, &now), (1, 1));
    }

    #[test]
    fn a_read_that_was_not_sent_counts_again() {
        let room = room_id!("!a:x.org");
        let mut reads = LocalReads::default();
        let now = counts((0, 0), (2, 0), None);
        let (first, second) = (reads.ticket(), reads.ticket());
        for ticket in [first, second] {
            reads.mark(room, ticket, None, &now, ClientCounts::NONE);
        }
        reads.failed(room, first);
        assert_eq!(badge(&mut reads, room, &now), (0, 0));
        reads.failed(room, second);
        assert_eq!(badge(&mut reads, room, &now), (2, 0));
    }

    #[test]
    fn a_read_of_an_ended_session_hides_nothing() {
        let room = room_id!("!a:x.org");
        let mut reads = LocalReads::default();
        let now = counts((0, 0), (2, 0), None);
        let old = reads.ticket();
        reads.clear();
        reads.mark(room, old, None, &now, ClientCounts::NONE);
        assert_eq!(badge(&mut reads, room, &now), (2, 0));
        let new = reads.ticket();
        reads.mark(room, new, None, &now, ClientCounts::NONE);
        assert_eq!(badge(&mut reads, room, &now), (0, 0));
    }

    #[test]
    fn only_so_many_superseded_reads_are_kept() {
        let room = room_id!("!a:x.org");
        let mut reads = LocalReads::default();
        for count in 1..=20 {
            let target = EventId::parse(format!("${count}")).unwrap();
            let now = counts((0, 0), (count, 0), None);
            let ticket = reads.ticket();
            reads.mark(room, ticket, Some(target), &now, ClientCounts::NONE);
        }
        assert_eq!(reads.rooms[room].earlier.len(), KEPT_EARLIER);
        // The receipt of the 19th is back before that of the 20th.
        let back = counts((0, 0), (2, 0), Some(event_id!("$19")));
        assert_eq!(badge(&mut reads, room, &back), (1, 0));
    }

    #[test]
    fn events_count_by_their_push_actions() {
        use matrix_sdk::ruma::push::{Action, HighlightTweakValue, Tweak};
        use matrix_sdk::ruma::serde::Raw;

        let event = |unsigned: serde_json::Value, actions: Vec<Action>| {
            let raw = Raw::new(&json!({
                "type": "m.room.message",
                "event_id": "$a",
                "sender": "@a:x.org",
                "origin_server_ts": 1,
                "content": {"msgtype": "m.text", "body": "hi"},
                "unsigned": unsigned,
            }));
            let mut event = TimelineEvent::from_plaintext(raw.unwrap().cast_unchecked());
            event.set_push_actions(actions);
            event
        };
        let highlight = || Action::SetTweak(Tweak::Highlight(HighlightTweakValue::Yes));
        let mut counted = ClientCounts::NONE;
        counted.add(&event(json!({}), vec![]));
        assert_eq!(counted, ClientCounts::NONE);
        counted.add(&event(json!({}), vec![Action::Notify]));
        counted.add(&event(json!({}), vec![Action::Notify, highlight()]));
        let deleted = json!({"redacted_because": {"type": "m.room.redaction"}});
        counted.add(&event(deleted, vec![Action::Notify, highlight()]));
        assert_eq!((counted.notifications, counted.mentions), (2, 1));
    }
}
