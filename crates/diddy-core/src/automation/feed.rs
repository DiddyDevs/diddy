//! New messages of all rooms, one after another and without gaps.
//!
//! The sync brings no more than the last message of a room that nobody has open: of three that
//! come in at once it leaves out two and says that there are more. The feed gets those from the
//! history. What was there before it started is not new.

use std::collections::{HashMap, HashSet, VecDeque};
use std::time::Duration;

use matrix_sdk::deserialized_responses::TimelineEvent;
use matrix_sdk::room::MessagesOptions;
use matrix_sdk::ruma::{EventId, OwnedRoomId, UInt};
use matrix_sdk::{Client, Room, RoomState};
use tokio::sync::broadcast::error::RecvError;

use super::history::{fetch_keys, read_all};
use super::post::{Post, PostKind};
use crate::retention::now_ms;
use crate::service::{Core, WeakCore};

/// What a gap may hold: more than that is told of as [`NewPost::missed`].
const GAP_PAGES: usize = 5;
const GAP_PAGE: u32 = 50;
/// How many events of a room are known by their ID. The sync may repeat the last few.
const KNOWN: usize = 300;
/// When a message that cannot be read is tried again: its key often comes right after it.
const KEY_WAITS: [u64; 4] = [1, 3, 10, 30];

/// A message that has just come in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewPost {
    pub post: Post,
    /// The room has more new messages before this one than the feed gets.
    pub missed: bool,
}

/// Which events of each room have been told of.
#[derive(Clone, Debug)]
struct Seen {
    started_ms: u64,
    rooms: HashMap<String, VecDeque<String>>,
}

impl Seen {
    fn knows(&self, room: &str, id: &str) -> bool {
        self.rooms
            .get(room)
            .is_some_and(|known| known.iter().any(|known| known == id))
    }

    /// Whether the history before an event leads further to new ones. The clock only counts for a
    /// room that is seen for the first time: it is the server's, and may be wrong.
    fn is_new(&self, room: &str, id: &str, sent_ms: u64) -> bool {
        if self.rooms.contains_key(room) {
            !self.knows(room, id)
        } else {
            sent_ms >= self.started_ms
        }
    }

    /// Takes the events of one response, the oldest first, and says which of them are new.
    fn take(&mut self, room: &str, events: &[(String, u64)]) -> Vec<bool> {
        let new: Vec<bool> = events
            .iter()
            .map(|(id, sent_ms)| self.is_new(room, id, *sent_ms))
            .collect();
        let known = self.rooms.entry(room.to_owned()).or_default();
        for (id, _) in events {
            if !known.contains(id) {
                known.push_back(id.clone());
            }
        }
        while known.len() > KNOWN {
            known.pop_front();
        }
        new
    }
}

fn id_and_time(event: &TimelineEvent) -> Option<(String, u64)> {
    let sent = event.raw().get_field::<u64>("origin_server_ts").ok()??;
    Some((event.event_id()?.to_string(), sent))
}

impl Core {
    /// The messages that come in from now on, also the user's own. Ends with the session; dropping
    /// the receiver stops it.
    pub fn watch_posts(&self) -> async_channel::Receiver<NewPost> {
        let (sender, receiver) = async_channel::unbounded();
        let core = self.clone();
        self.spawn(async move {
            let Ok(client) = core.client().await else {
                return;
            };
            let feed = feed(core.downgrade(), client, sender);
            core.spawn_for_session(feed).await;
        });
        receiver
    }
}

async fn feed(core: WeakCore, client: Client, sender: async_channel::Sender<NewPost>) {
    let mut updates = client.subscribe_to_all_room_updates();
    let mut seen = Seen {
        started_ms: now_ms(),
        rooms: HashMap::new(),
    };
    // Every room may have a gap that no response tells of, until its next message.
    let mut skipped: Option<HashSet<OwnedRoomId>> = None;
    loop {
        let update = tokio::select! {
            () = sender.closed() => return,
            update = updates.recv() => update,
        };
        let update = match update {
            Ok(update) => update,
            Err(RecvError::Lagged(_)) => {
                skipped = Some(HashSet::new());
                continue;
            }
            Err(RecvError::Closed) => return,
        };
        let Some(core) = core.upgrade() else { return };
        for (room_id, update) in update.joined {
            let Some(room) = client.get_room(&room_id) else {
                continue;
            };
            if room.state() != RoomState::Joined || update.timeline.events.is_empty() {
                continue;
            }
            let after_skip = skipped.as_mut().is_some_and(|done| done.insert(room_id));
            let gap = (update.timeline.limited || after_skip)
                .then_some(update.timeline.prev_batch.as_deref());
            let news = news(&mut seen, &room, update.timeline.events.clone(), gap).await;
            tell(&core, &room, news, &sender).await;
        }
    }
}

/// The events of one response and what the feed has fetched from before them.
struct Batch<E> {
    /// The oldest first, with ID and time.
    events: VecDeque<(String, u64, E)>,
    /// New events before these may be missing.
    missed: bool,
}

impl<E> Batch<E> {
    /// `gap`: the response says that there is more before its events.
    fn new(seen: &Seen, room: &str, events: Vec<(String, u64, E)>, gap: bool) -> Self {
        let first = events.first();
        let first_is_new = first.is_some_and(|(id, sent, _)| seen.is_new(room, id, *sent));
        Self {
            events: events.into(),
            missed: gap && first_is_new,
        }
    }

    /// Takes a page of the history before the events, the newest first. `last`: the room begins
    /// there.
    fn add_page(&mut self, seen: &Seen, room: &str, page: Vec<(String, u64, E)>, last: bool) {
        for (id, sent, event) in page {
            // The history may begin with what the response had.
            if self.events.iter().any(|(known, ..)| *known == id) {
                continue;
            }
            if !seen.is_new(room, &id, sent) {
                self.missed = false;
                return;
            }
            self.events.push_front((id, sent, event));
        }
        if last {
            self.missed = false;
        }
    }

    /// The new events, and whether some before them are missing still.
    fn finish(self, seen: &mut Seen, room: &str) -> (Vec<E>, bool) {
        let known: Vec<_> = self
            .events
            .iter()
            .map(|(id, sent, _)| (id.clone(), *sent))
            .collect();
        let new = seen.take(room, &known);
        let events = self.events.into_iter().zip(new);
        let events = events.filter_map(|((.., event), new)| new.then_some(event));
        (events.collect(), self.missed)
    }
}

fn named(events: Vec<TimelineEvent>) -> Vec<(String, u64, TimelineEvent)> {
    let named = events.into_iter().filter_map(|event| {
        let (id, sent) = id_and_time(&event)?;
        Some((id, sent, event))
    });
    named.collect()
}

/// The new events among `events` and in the gap before them, which `gap` is the token of.
async fn news(
    seen: &mut Seen,
    room: &Room,
    events: Vec<TimelineEvent>,
    gap: Option<Option<&str>>,
) -> (Vec<TimelineEvent>, bool) {
    let room_id = room.room_id().as_str();
    let mut batch = Batch::new(seen, room_id, named(events), gap.is_some());
    let mut from = gap.flatten().map(str::to_owned);
    for _ in 0..GAP_PAGES {
        if !batch.missed {
            break;
        }
        let mut options = MessagesOptions::backward().from(from.as_deref());
        options.limit = UInt::from(GAP_PAGE);
        match room.messages(options).await {
            Ok(page) => {
                let last = page.end.is_none() || page.end == from;
                batch.add_page(seen, room_id, named(page.chunk), last);
                from = page.end;
            }
            Err(err) => {
                tracing::warn!("the messages of a gap could not be loaded: {err}");
                break;
            }
        }
    }
    batch.finish(seen, room_id)
}

async fn tell(
    core: &Core,
    room: &Room,
    (mut events, mut missed): (Vec<TimelineEvent>, bool),
    sender: &async_channel::Sender<NewPost>,
) {
    if events.is_empty() {
        return;
    }
    fetch_keys(room, &mut events).await;
    for post in read_all(room, &events).await {
        // Said once, with the first message after the gap.
        let new = NewPost {
            post,
            missed: std::mem::take(&mut missed),
        };
        if new.post.kind == PostKind::Unreadable {
            core.spawn(read_later(room.clone(), new, sender.clone()));
        } else {
            let _ = sender.try_send(new);
        }
    }
}

/// Tells of a message once its key is there, or that it stays unreadable.
async fn read_later(room: Room, mut new: NewPost, sender: async_channel::Sender<NewPost>) {
    if let Ok(event_id) = EventId::parse(&new.post.event_id) {
        for wait in KEY_WAITS {
            tokio::time::sleep(Duration::from_secs(wait)).await;
            let Ok(event) = room.event(&event_id, None).await else {
                continue;
            };
            let read = read_all(&room, &[event]).await.pop();
            if let Some(post) = read.filter(|post| post.kind != PostKind::Unreadable) {
                new.post = post;
                break;
            }
        }
    }
    let _ = sender.try_send(new);
}

#[cfg(test)]
mod spec;

#[cfg(test)]
mod tests {
    use super::*;

    fn seen() -> Seen {
        Seen {
            started_ms: 100,
            rooms: HashMap::new(),
        }
    }

    fn events(events: &[(&str, u64)]) -> Vec<(String, u64)> {
        events
            .iter()
            .map(|(id, t)| ((*id).to_owned(), *t))
            .collect()
    }

    #[test]
    fn what_was_there_before_is_not_new() {
        let mut seen = seen();
        assert_eq!(
            seen.take("!r", &events(&[("$1", 99), ("$2", 100)])),
            [false, true]
        );
    }

    #[test]
    fn a_wrong_clock_does_not_hide_later_messages() {
        let mut seen = seen();
        seen.take("!r", &events(&[("$1", 10)]));
        assert_eq!(
            seen.take("!r", &events(&[("$1", 10), ("$2", 11)])),
            [false, true]
        );
    }

    #[test]
    fn nothing_is_told_twice() {
        let mut seen = seen();
        let batch = events(&[("$1", 200)]);
        assert_eq!(seen.take("!r", &batch), [true]);
        assert_eq!(seen.take("!r", &batch), [false]);
        // The same ID elsewhere is another event.
        assert_eq!(seen.take("!s", &batch), [true]);
    }

    #[test]
    fn the_memory_of_a_room_is_bounded() {
        let mut seen = seen();
        for n in 0..KNOWN + 5 {
            seen.take("!r", &events(&[(&format!("${n}"), 200)]));
        }
        assert_eq!(seen.rooms["!r"].len(), KNOWN);
        assert!(seen.knows("!r", &format!("${}", KNOWN + 4)));
    }
}
