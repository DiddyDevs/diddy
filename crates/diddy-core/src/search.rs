use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use anyhow::{Context as _, Result, anyhow};
use futures_util::StreamExt as _;
use matrix_sdk::cross_process_lock::MappedCrossProcessLockState;
use matrix_sdk::deserialized_responses::TimelineEvent;
use matrix_sdk::room::{Messages, MessagesOptions};
use matrix_sdk::ruma::api::client::filter::RoomEventFilter;
use matrix_sdk::ruma::api::client::search::search_events::v3::{
    Categories, Criteria, EventContext, OrderBy, Request, SearchKeys,
};
use matrix_sdk::ruma::api::error::ErrorKind;
use matrix_sdk::ruma::events::ignored_user_list::IgnoredUserListEventContent;
use matrix_sdk::ruma::{OwnedRoomId, OwnedUserId, RoomId, UInt, UserId};
use matrix_sdk::{Client, Room, RoomState};
use serde::Deserialize;
use serde_json::Value;
use tokio::sync::{Mutex, oneshot};

use crate::encryption_service::with_backed_up_keys;
use crate::ignored_users::ignored_user_ids;
use crate::message_actions::raw_quote_text;
use crate::retention::{all_expired, event_expired, is_expired};
use crate::room_media::{history_filter, next_token};
use crate::service::{Core, CoreFuture};
use crate::timeline::{distinct_users, member_profiles};
use crate::trust::{self, TrustWarning};
use crate::visible_text;

/// One message found by [`Core::search_messages`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchHit {
    pub room_id: String,
    /// The message the timeline shows: for an edit, the edited original.
    pub event_id: String,
    pub sender_id: String,
    pub sender_name: String,
    /// Milliseconds since the epoch.
    pub timestamp_ms: u64,
    /// Plain text around the match.
    pub snippet: String,
    /// Set in rooms that are encrypted now: what the server finds was not.
    pub trust: Option<TrustWarning>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SearchOrder {
    /// Newest first.
    #[default]
    Recent,
    /// Best match first, as the server ranks it.
    Relevance,
}

/// What [`Core::search_messages`] looks for.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MessageSearchQuery {
    pub term: String,
    /// The rooms to search; empty searches every joined room.
    pub rooms: Vec<String>,
    pub order: SearchOrder,
    /// The previous page's [`SearchResults::next_batch`]; `None` for the
    /// first page.
    pub next_batch: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SearchResults {
    /// In the order asked for. Within one page each message appears once;
    /// across pages the server may repeat a message (an edit and its original
    /// matching on different pages), so a view that appends pages dedupes by
    /// `event_id`.
    pub hits: Vec<SearchHit>,
    /// Pass back to load the next page; `None` at the end.
    pub next_batch: Option<String>,
    /// The words the server matched (stemmed forms included), for marking
    /// them in the snippets.
    pub highlights: Vec<String>,
}

const PAGE_SIZE: u32 = 20;

/// Events asked for per round of a search through a room's history.
const HISTORY_PAGE_SIZE: u32 = 100;

/// A search through a room's history gives the user the say again after this many rounds, each
/// one request for older events…
pub const HISTORY_ROUNDS: usize = 5;

/// …or once it has found this many messages.
pub const HISTORY_HITS: usize = 20;

/// The most messages [`Core::search_stored_history`] finds: older ones come with the rounds.
const STORED_HITS: usize = 200;

/// Stored messages looked at together, so that not all of a large room are unpacked at once.
const STORED_CHUNK: usize = 1000;

/// One stretch of a room's history, searched on this device by [`Core::search_room_history`] or
/// [`Core::search_history_round`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HistoryPage {
    /// Newest first.
    pub hits: Vec<SearchHit>,
    /// Where the next older stretch starts; `None` at the beginning of the room.
    pub next: Option<String>,
    /// When the oldest event looked at was sent, milliseconds since the epoch.
    pub searched_to_ms: Option<u64>,
    /// Messages that could not be searched, as their key is not here.
    pub unreadable: usize,
    /// The event IDs of everything that was read, found or not. What a preview had of these may
    /// have been edited or deleted since.
    pub read: HashSet<String>,
}

impl HistoryPage {
    /// Adds the stretch before this one.
    fn append(&mut self, older: Self) {
        for hit in older.hits {
            if self.hits.iter().all(|known| known.event_id != hit.event_id) {
                self.hits.push(hit);
            }
        }
        self.next = older.next;
        self.searched_to_ms = self
            .searched_to_ms
            .into_iter()
            .chain(older.searched_to_ms)
            .min();
        self.unreadable += older.unreadable;
        self.read.extend(older.read);
    }
}

/// What the rounds of one search through a room's history hand on to the older ones. A new
/// search starts with an empty one.
#[derive(Clone, Default)]
pub struct HistoryTrail(Arc<Mutex<Trail>>);

#[derive(Default)]
struct Trail {
    /// The sessions the key backup was asked about: once about each.
    asked: HashSet<String>,
    /// The edits so far, newest first: the messages they change can be in an older round.
    edits: Vec<Value>,
}

impl Trail {
    fn keep_edits(&mut self, events: &[Value]) {
        let edits = events
            .iter()
            .filter(|event| event["content"]["m.relates_to"]["rel_type"] == "m.replace");
        self.edits.extend(edits.cloned());
    }
}

/// Does `work` until the other end of `dropped` is gone, as nobody waits for the result then.
async fn while_wanted<T>(
    work: impl Future<Output = Result<T>>,
    dropped: oneshot::Receiver<()>,
) -> Result<T> {
    tokio::select! {
        result = work => result,
        _ = dropped => Err(anyhow!("the search was given up")),
    }
}

/// Longest snippet in characters, ellipses not counted.
const SNIPPET_CHARS: usize = 160;

/// Characters kept before the first match when a snippet is cut.
const SNIPPET_LEAD: usize = 40;

/// Search only the readable messages in the open timeline. The term never
/// leaves the device, including when there are no matches.
pub fn search_loaded(
    room: &str,
    items: &[crate::TimelineItem],
    filter: &crate::TimelineFilter,
    term: &str,
    order: SearchOrder,
) -> SearchResults {
    use crate::{EventContent, ItemKind};
    let needle = term.trim().to_lowercase();
    if needle.is_empty() {
        return SearchResults::default();
    }
    let mut matches: Vec<_> = items
        .iter()
        .rev()
        .filter_map(|item| {
            let ItemKind::Event(event) = &item.kind else {
                return None;
            };
            let EventContent::Message {
                body,
                formatted_html,
                ..
            } = &event.content
            else {
                return None;
            };
            if !filter.shows(event) {
                return None;
            }
            let plain = crate::message_actions::quote_text(body, formatted_html.as_deref());
            let body = visible_text::clean(&plain);
            let position = position_of(&body, &needle)?;
            Some((
                position,
                SearchHit {
                    room_id: room.to_owned(),
                    event_id: event.event_id.clone()?,
                    sender_id: event.sender.id.clone(),
                    sender_name: event.sender.name.clone(),
                    timestamp_ms: event.timestamp_ms,
                    snippet: snippet(&body, &[], term),
                    trust: event.trust,
                },
            ))
        })
        .collect();
    if order == SearchOrder::Relevance {
        matches.sort_by_key(|(position, _)| *position);
    }
    SearchResults {
        hits: matches.into_iter().map(|(_, hit)| hit).collect(),
        highlights: vec![term.trim().to_owned()],
        next_batch: None,
    }
}

/// Where `text` contains the whole of `needle`, which is in lower case, ignoring case.
fn position_of(text: &str, needle: &str) -> Option<usize> {
    text.to_lowercase().find(needle)
}

/// The messages among `events` (decrypted where the key was there, newest first) that contain
/// `term`, as they read now. An edit is never one itself: its original is, with the edit the
/// server bundled, or else the newest edit of the same sender among `events` and `newer_edits`,
/// those of the newer rounds.
fn history_hits(
    events: &[Value],
    newer_edits: &[Value],
    term: &str,
    cutoff: Option<u64>,
    ignored: &HashSet<String>,
) -> Vec<RawHit> {
    let needle = term.trim().to_lowercase();
    if needle.is_empty() {
        return Vec::new();
    }
    let readable = |events: &[Value]| -> Vec<HitEvent> {
        events
            .iter()
            .filter(|event| event["type"] == "m.room.message" && !event_expired(event, cutoff))
            .filter_map(|event| HitEvent::deserialize(event).ok())
            .filter(|event| event.unsigned.redacted_because.is_none())
            .collect()
    };
    let newer_edits = readable(newer_edits);
    let messages = readable(events);
    let mut edits: HashMap<(&str, &str), &HitEvent> = HashMap::new();
    for edit in newer_edits.iter().chain(&messages) {
        if let Some(original) = edit.replaces() {
            let newest = edits
                .entry((original, edit.sender.as_str()))
                .or_insert(edit);
            if edit.origin_server_ts > newest.origin_server_ts {
                *newest = edit;
            }
        }
    }
    messages
        .iter()
        .filter(|event| event.replaces().is_none() && !ignored.contains(&event.sender))
        .filter_map(|event| {
            let bundled = event
                .unsigned
                .relations
                .as_ref()
                .and_then(|relations| relations.replace.as_deref())
                .is_some_and(|edit| edit.content.new_content.is_some());
            let edit = edits.get(&(event.event_id.as_str(), event.sender.as_str()));
            let mut event = event.clone();
            if !bundled && let Some(edit) = edit {
                event.unsigned.relations = Some(Relations {
                    replace: Some(Box::new((*edit).clone())),
                });
            }
            let text = event.current_text()?;
            let text = visible_text::clean(&text);
            position_of(&text, &needle)?;
            Some(RawHit {
                event,
                profile_name: None,
            })
        })
        .collect()
}

/// Whether `event` is a message that stayed encrypted.
fn locked(event: &Value) -> bool {
    event["type"] == "m.room.encrypted" && event["unsigned"]["redacted_because"].is_null()
}

/// How many of `events` are messages that stayed encrypted.
fn unreadable(events: &[Value], cutoff: Option<u64>) -> usize {
    events
        .iter()
        .filter(|event| locked(event) && !event_expired(event, cutoff))
        .count()
}

/// The [`HistoryPage::read`] of `events`.
fn read_ids(events: &[Value]) -> HashSet<String> {
    events
        .iter()
        .filter(|event| !locked(event))
        .filter_map(|event| Some(event["event_id"].as_str()?.to_owned()))
        .collect()
}

/// `event` as JSON.
fn as_json(event: &TimelineEvent) -> Option<Value> {
    serde_json::from_str(event.raw().json().get()).ok()
}

/// The newest [`STORED_HITS`] messages among `events`, in any order, that contain `term`, newest
/// first, and the events they are. Goes by [`history_hits`], chunk by chunk as the rounds do.
fn stored_hits(
    events: Vec<TimelineEvent>,
    term: &str,
    cutoff: Option<u64>,
    ignored: &HashSet<String>,
) -> (Vec<RawHit>, Vec<TimelineEvent>) {
    // Events from before the SDK kept the time next to them have it only inside.
    let sent = |event: &TimelineEvent| {
        event
            .timestamp
            .map(|at| u64::from(at.get()))
            .or_else(|| event.raw().get_field("origin_server_ts").ok().flatten())
            .unwrap_or(0)
    };
    let mut events: Vec<(u64, TimelineEvent)> = events
        .into_iter()
        .map(|event| (sent(&event), event))
        .collect();
    events.sort_by_key(|(sent, _)| Reverse(*sent));
    let mut trail = Trail::default();
    let mut hits = Vec::new();
    for chunk in events.chunks(STORED_CHUNK) {
        let json: Vec<Value> = chunk
            .iter()
            .filter_map(|(_, event)| as_json(event))
            .collect();
        hits.extend(history_hits(&json, &trail.edits, term, cutoff, ignored));
        if hits.len() >= STORED_HITS {
            hits.truncate(STORED_HITS);
            break;
        }
        trail.keep_edits(&json);
    }
    let found: HashSet<&str> = hits.iter().map(|hit| hit.event.event_id.as_str()).collect();
    let events = events
        .into_iter()
        .map(|(_, event)| event)
        .filter(|event| {
            event
                .event_id()
                .is_some_and(|id| found.contains(id.as_str()))
        })
        .collect();
    (hits, events)
}

/// The messages of `room` that the event cache has stored, in no order, edits included. Locked
/// ones are left out: the SDK stores them again once it has read them.
async fn stored_messages(room: &Room) -> Result<Vec<TimelineEvent>> {
    let client = room.client();
    let store = client
        .event_cache_store()
        .lock()
        .await
        .map_err(crate::tasks::error)?;
    // Dirty only means that what the SDK has in memory is behind the store.
    let (MappedCrossProcessLockState::Clean(store) | MappedCrossProcessLockState::Dirty(store)) =
        store;
    store
        .get_room_events(room.room_id(), Some("m.room.message"), None)
        .await
        .map_err(crate::tasks::error)
}

/// What [`Core::search_stored_history`] finds in `room`.
async fn search_stored(
    room: &Room,
    term: String,
    cutoff: Option<u64>,
    ignored: HashSet<String>,
) -> Result<Vec<SearchHit>> {
    let stored = stored_messages(room).await?;
    let (hits, events, term) = crate::tasks::task::spawn_blocking(move || {
        let (hits, events) = stored_hits(stored, &term, cutoff, &ignored);
        (hits, events, term)
    })
    .await
    .map_err(crate::tasks::error)?;
    Ok(shown_hits(room, hits, &events, &term).await)
}

/// `hits` of `room` with the names of their senders and their warnings. `events` has the event
/// of each.
async fn shown_hits(
    room: &Room,
    mut hits: Vec<RawHit>,
    events: &[TimelineEvent],
    term: &str,
) -> Vec<SearchHit> {
    let senders: Vec<OwnedUserId> = hits
        .iter()
        .filter_map(|hit| UserId::parse(&hit.event.sender).ok())
        .collect();
    let senders = distinct_users(senders.iter().map(|sender| &**sender));
    let profiles = member_profiles(room, &senders).await.unwrap_or_default();
    for hit in &mut hits {
        hit.profile_name = UserId::parse(&hit.event.sender)
            .ok()
            .and_then(|sender| profiles.get(&sender)?.name.clone());
    }
    let mut hits = resolve_hits(
        hits,
        Some(room.room_id().as_str()),
        &[term.to_owned()],
        term,
    );
    for hit in &mut hits {
        let event = events.iter().find(|event| {
            event
                .event_id()
                .is_some_and(|id| id.as_str() == hit.event_id)
        });
        if let Some(event) = event {
            hit.trust = trust::of_event(room, event).await;
        }
    }
    hits
}

/// The people the account blocks, as far as the last sync told.
async fn ignored_senders(client: &Client) -> HashSet<String> {
    let list = client
        .account()
        .account_data::<IgnoredUserListEventContent>()
        .await
        .ok()
        .flatten();
    list.and_then(|list| list.deserialize().ok())
        .map(|list| ignored_user_ids(&list).into_iter().collect())
        .unwrap_or_default()
}

/// What a search of a room's history goes by.
struct HistorySearch {
    room: Room,
    /// Messages from before this have expired.
    cutoff: Option<u64>,
    ignored: HashSet<String>,
}

/// `term` without the space around it, if there is anything to look for.
fn searched_term(term: &str) -> Result<String> {
    match term.trim() {
        "" => Err(anyhow!(SearchFailure::EmptyQuery.message())),
        term => Ok(term.to_owned()),
    }
}

impl Core {
    /// Searches one stretch of a room's history on this device, older than `from` (`None`
    /// starts at the newest message): for encrypted rooms, whose messages the server cannot
    /// read. The term is neither sent nor logged; the server is only asked for the events.
    /// The page can have no hits and still a `next` one. It is up to [`HISTORY_ROUNDS`] rounds
    /// in one answer, for who cannot show them one by one.
    pub fn search_room_history(
        &self,
        room_id: String,
        term: String,
        from: Option<String>,
    ) -> CoreFuture<HistoryPage> {
        let core = self.clone();
        self.run(async move {
            let mut trail = Trail::default();
            let mut found = HistoryPage {
                next: from,
                ..HistoryPage::default()
            };
            for _ in 0..HISTORY_ROUNDS {
                let from = found.next.clone();
                match core.history_round(&room_id, &term, from, &mut trail).await {
                    Ok(older) => found.append(older),
                    // What was found is worth more than the error. `next` stays where this
                    // round started, so the next page asks again.
                    Err(_) if !found.hits.is_empty() => break,
                    Err(err) => return Err(err),
                }
                if found.hits.len() >= HISTORY_HITS || found.next.is_none() {
                    break;
                }
            }
            Ok(found)
        })
    }

    /// One round of [`Core::search_room_history`], so that its hits can be shown before the next
    /// one is asked for. All rounds of a search get the same `trail`. Dropping the answer ends
    /// the request and the key downloads.
    pub fn search_history_round(
        &self,
        room_id: String,
        term: String,
        from: Option<String>,
        trail: HistoryTrail,
    ) -> CoreFuture<HistoryPage> {
        let core = self.clone();
        let (wanted, dropped) = oneshot::channel();
        let answer = self.run(while_wanted(
            async move {
                let mut trail = trail.0.lock().await;
                core.history_round(&room_id, &term, from, &mut trail).await
            },
            dropped,
        ));
        Box::pin(async move {
            let _wanted = wanted;
            answer.await
        })
    }

    /// What the events stored on this device have for a search through a room's history, newest
    /// first: to show while [`Core::search_history_round`] asks the server. Needs no request, but
    /// the store has gaps and may have missed an edit or a deletion, so it does not stand for
    /// any stretch of the history, and a round that has [`HistoryPage::read`] a message knows
    /// better.
    pub fn search_stored_history(
        &self,
        room_id: String,
        term: String,
    ) -> CoreFuture<Vec<SearchHit>> {
        let core = self.clone();
        self.run(async move {
            let term = searched_term(&term)?;
            let HistorySearch {
                room,
                cutoff,
                ignored,
            } = core.history_search(&room_id).await?;
            search_stored(&room, term, cutoff, ignored).await
        })
    }

    /// The room a search of its history looks in, and what it leaves out.
    async fn history_search(&self, room_id: &str) -> Result<HistorySearch> {
        let room_id =
            RoomId::parse(room_id).map_err(|_| anyhow!(SearchFailure::BadRoom.message()))?;
        let client = self.client().await?;
        let room = client
            .get_room(&room_id)
            .filter(|room| room.state() == RoomState::Joined)
            .context(diddy_i18n::t!("You are not in this room."))?;
        Ok(HistorySearch {
            cutoff: self.retention_cutoff(&room).await,
            ignored: ignored_senders(&client).await,
            room,
        })
    }

    async fn history_round(
        &self,
        room_id: &str,
        term: &str,
        from: Option<String>,
        trail: &mut Trail,
    ) -> Result<HistoryPage> {
        let term = searched_term(term)?;
        let HistorySearch {
            room,
            cutoff,
            ignored,
        } = self.history_search(room_id).await?;

        let mut options = MessagesOptions::backward();
        options.limit = UInt::from(HISTORY_PAGE_SIZE);
        options.from = from.clone();
        options.filter = history_filter(true);
        let Messages { end, chunk, .. } = room
            .messages(options)
            .await
            .map_err(crate::tasks::error)
            .context(diddy_i18n::t!("Could not load older messages."))?;
        // Each event as JSON, and as the SDK has it for its warning.
        let mut events: Vec<Value> = Vec::new();
        let mut read = Vec::new();
        for event in with_backed_up_keys(&room, chunk, &mut trail.asked).await {
            let Some(json) = as_json(&event) else {
                continue;
            };
            events.push(json);
            read.push(event);
        }
        let times = || {
            events
                .iter()
                .filter_map(|event| event["origin_server_ts"].as_u64())
        };
        let mut next = next_token(from.as_deref(), end);
        if all_expired(times(), cutoff) {
            next = None;
        }
        let searched_to_ms = times().min();
        let raw_hits = history_hits(&events, &trail.edits, &term, cutoff, &ignored);
        trail.keep_edits(&events);
        let hits = shown_hits(&room, raw_hits, &read, &term).await;
        Ok(HistoryPage {
            hits,
            next,
            searched_to_ms,
            unreadable: unreadable(&events, cutoff),
            read: read_ids(&events),
        })
    }

    /// Searches message text, in the rooms of `query` or in all joined rooms,
    /// newest or best match first. Pass the previous page's `next_batch` to
    /// continue.
    ///
    /// Uses the server's `/search` API, so only unencrypted messages are
    /// found: a homeserver cannot read encrypted rooms. An empty query fails
    /// with a user-facing message without asking the server; server errors
    /// (rate limits, servers without search) are turned into sentences the UI
    /// can show as they are.
    pub fn search_messages(&self, query: MessageSearchQuery) -> CoreFuture<SearchResults> {
        let core = self.clone();
        self.run(async move {
            let MessageSearchQuery {
                term,
                rooms,
                order,
                next_batch,
            } = query;
            let term = term.trim().to_owned();
            if term.is_empty() {
                return Err(anyhow!(SearchFailure::EmptyQuery.message()));
            }
            let rooms = rooms
                .iter()
                .map(RoomId::parse)
                .collect::<Result<Vec<_>, _>>()
                .map_err(|_| anyhow!(SearchFailure::BadRoom.message()))?;
            // With one room a hit without a room id is from that room.
            let room_id = match rooms.as_slice() {
                [room] => Some(room.to_string()),
                _ => None,
            };
            let client = core.client().await?;

            let mut filter = RoomEventFilter::default();
            filter.limit = Some(UInt::from(PAGE_SIZE));
            filter.rooms = (!rooms.is_empty()).then_some(rooms);
            let mut context = EventContext::new();
            // Only the sender's profile is wanted, not the messages around it.
            context.before_limit = UInt::MIN;
            context.after_limit = UInt::MIN;
            context.include_profile = true;
            let mut criteria = Criteria::new(term.clone());
            // Message text only: room names and topics are not messages.
            criteria.keys = Some(vec![SearchKeys::ContentBody]);
            criteria.filter = filter;
            criteria.order_by = Some(match order {
                SearchOrder::Recent => OrderBy::Recent,
                SearchOrder::Relevance => OrderBy::Rank,
            });
            criteria.event_context = context;
            criteria.include_state = Some(false);
            let mut categories = Categories::new();
            categories.room_events = Some(criteria);
            let mut request = Request::new(categories);
            request.next_batch = next_batch.filter(|token| !token.is_empty());

            let response = client.send(request).await.map_err(|err| {
                let status = err
                    .as_client_api_error()
                    .map(|error| error.status_code.as_u16());
                let failure =
                    SearchFailure::classify(err.client_api_error_kind(), status, &err.to_string());
                tracing::warn!("message search failed: {err}");
                anyhow!(failure.message())
            })?;

            let events = response.search_categories.room_events;
            let mut raw_hits = Vec::with_capacity(events.results.len());
            for result in events.results {
                let Some(event) = result.result else { continue };
                let event = match event.deserialize_as_unchecked::<HitEvent>() {
                    Ok(event) => event,
                    Err(err) => {
                        tracing::debug!("skipping unreadable search hit: {err}");
                        continue;
                    }
                };
                let profile_name = UserId::parse(&event.sender).ok().and_then(|sender| {
                    result
                        .context
                        .profile_info
                        .get(&sender)
                        .and_then(|profile| profile.displayname.clone())
                });
                raw_hits.push(RawHit {
                    event,
                    profile_name,
                });
            }

            // Fall back to the locally known member name when the server did
            // not send a profile (it is optional): batch lookups across rooms
            // in parallel instead of waiting on each room serially.
            let lookups: Vec<_> = unnamed_senders(&raw_hits, room_id.as_deref())
                .into_iter()
                .filter_map(|(hit_room, senders)| {
                    let room = client.get_room(&hit_room)?;
                    let users = distinct_users(senders.iter().map(|(_, sender)| &**sender));
                    Some((room, users, senders))
                })
                .collect();
            let resolved: Vec<_> = futures_util::stream::iter(lookups)
                .map(|(room, users, senders)| async move {
                    let profiles = member_profiles(&room, &users).await;
                    (senders, profiles)
                })
                .buffer_unordered(8)
                .collect()
                .await;
            for (senders, profiles) in resolved {
                let Some(profiles) = profiles else {
                    continue;
                };
                for (index, sender) in senders {
                    raw_hits[index].profile_name = profiles
                        .get(&sender)
                        .and_then(|profile| profile.name.clone());
                }
            }

            let mut hits = resolve_hits(raw_hits, room_id.as_deref(), &events.highlights, &term);
            // An edit is found under its own, later, time; that goes unnoticed.
            let found: BTreeSet<&str> = hits.iter().map(|hit| hit.room_id.as_str()).collect();
            let found: Vec<_> = found
                .into_iter()
                .filter_map(|id| client.get_room(&RoomId::parse(id).ok()?))
                .collect();
            let mut encrypted = HashMap::new();
            for room in &found {
                if room.encryption_state().is_encrypted() {
                    let since = trust::encrypted_since(room).await;
                    encrypted.insert(room.room_id().to_string(), since);
                }
            }
            warn_of_clear_hits(&mut hits, &encrypted);
            let cutoffs = core.retention_cutoffs(found).await;
            hits.retain(|hit| !is_expired(hit.timestamp_ms, cutoffs.get(&hit.room_id).copied()));

            Ok(SearchResults {
                hits,
                next_batch: events.next_batch.filter(|token| !token.is_empty()),
                highlights: events.highlights,
            })
        })
    }
}

/// Why a search did not return results. [`SearchFailure::message`] is shown
/// to the user as it is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum SearchFailure {
    EmptyQuery,
    BadRoom,
    RateLimited,
    /// The homeserver has no `/search` endpoint, or has search turned off.
    Unsupported,
    /// Searching a room the user is not (or no longer) in.
    Forbidden,
    Other(String),
}

impl SearchFailure {
    /// `status` is the HTTP status of the error response, if it had one.
    pub(crate) fn classify(
        kind: Option<&ErrorKind>,
        status: Option<u16>,
        description: &str,
    ) -> Self {
        match kind {
            Some(ErrorKind::LimitExceeded(_)) => Self::RateLimited,
            Some(ErrorKind::Unrecognized) => Self::Unsupported,
            Some(ErrorKind::Forbidden) => Self::Forbidden,
            // A server without the endpoint may answer 404/405 without a
            // Matrix error code (reverse proxies, some lightweight servers).
            _ if matches!(status, Some(404 | 405 | 501)) => Self::Unsupported,
            _ => Self::Other(description.to_owned()),
        }
    }

    pub(crate) fn message(&self) -> String {
        match self {
            Self::EmptyQuery => diddy_i18n::t!("Enter something to search for.").into(),
            Self::BadRoom => {
                diddy_i18n::t!("That room cannot be searched: its ID is not valid.").into()
            }
            Self::RateLimited => {
                diddy_i18n::t!("The server asks you to slow down. Try again in a moment.").into()
            }
            Self::Unsupported => {
                diddy_i18n::t!("Your homeserver does not support message search.").into()
            }
            Self::Forbidden => {
                diddy_i18n::t!("You cannot search this room. You may have left it.").into()
            }
            Self::Other(description) => {
                diddy_i18n::t!("Message search failed: {{error}}", error = description)
            }
        }
    }
}

/// The parts of a matched event the conversion reads. Deserialised leniently
/// (everything but the ids optional) so one odd event does not fail a page.
#[derive(Clone, Debug, Default, Deserialize)]
pub(crate) struct HitEvent {
    event_id: String,
    #[serde(default)]
    room_id: Option<String>,
    sender: String,
    #[serde(default)]
    origin_server_ts: u64,
    #[serde(default)]
    content: HitContent,
    #[serde(default)]
    unsigned: HitUnsigned,
}

#[derive(Clone, Debug, Default, Deserialize)]
struct HitContent {
    #[serde(flatten)]
    text: HitText,
    #[serde(default, rename = "m.new_content")]
    new_content: Option<HitText>,
    #[serde(default, rename = "m.relates_to")]
    relates_to: Option<Relation>,
}

#[derive(Clone, Debug, Default, Deserialize)]
struct HitText {
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    format: Option<String>,
    #[serde(default)]
    formatted_body: Option<String>,
}

impl HitText {
    /// As one line would quote it. `None` for what is not a message.
    fn plain(&self) -> Option<String> {
        let (format, html) = (self.format.as_deref(), self.formatted_body.as_deref());
        Some(raw_quote_text(self.body.as_deref()?, format, html))
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
struct Relation {
    #[serde(default)]
    rel_type: Option<String>,
    #[serde(default)]
    event_id: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
struct HitUnsigned {
    #[serde(default)]
    redacted_because: Option<serde_json::Value>,
    #[serde(default, rename = "m.relations")]
    relations: Option<Relations>,
}

#[derive(Clone, Debug, Default, Deserialize)]
struct Relations {
    /// The latest edit, bundled by the server (a full event since Matrix 1.7).
    #[serde(default, rename = "m.replace")]
    replace: Option<Box<HitEvent>>,
}

impl HitEvent {
    /// The event this one edits, if it is an `m.replace` edit.
    fn replaces(&self) -> Option<&str> {
        let relation = self.content.relates_to.as_ref()?;
        (relation.rel_type.as_deref() == Some("m.replace"))
            .then_some(relation.event_id.as_deref())
            .flatten()
    }

    /// The text the timeline shows for this message now.
    fn current_text(&self) -> Option<String> {
        if self.replaces().is_some() {
            return self.content.new_content.as_ref()?.plain();
        }
        // An edit the server bundled is only trusted from the same sender
        // (Matrix spec, "Validity of replacement events").
        let bundled = self
            .unsigned
            .relations
            .as_ref()
            .and_then(|relations| relations.replace.as_deref())
            .filter(|edit| edit.sender == self.sender && edit.replaces() == Some(&self.event_id))
            .and_then(|edit| edit.content.new_content.as_ref()?.plain());
        bundled.or_else(|| self.content.text.plain())
    }
}

/// A matched event plus the sender's display name, as far as it is known.
#[derive(Clone, Debug)]
pub(crate) struct RawHit {
    pub(crate) event: HitEvent,
    pub(crate) profile_name: Option<String>,
}

/// The hits that need a locally known sender name, by room: their index and
/// sender. Those are the hits the server sent no profile for, whose room (the
/// hit's own, else `default_room`) and sender are valid IDs.
fn unnamed_senders(
    hits: &[RawHit],
    default_room: Option<&str>,
) -> BTreeMap<OwnedRoomId, Vec<(usize, OwnedUserId)>> {
    let mut by_room: BTreeMap<OwnedRoomId, Vec<(usize, OwnedUserId)>> = BTreeMap::new();
    for (index, hit) in hits.iter().enumerate() {
        if hit.profile_name.is_some() {
            continue;
        }
        let room = hit.event.room_id.as_deref().or(default_room);
        let (Some(Ok(room)), Ok(sender)) =
            (room.map(RoomId::parse), UserId::parse(&hit.event.sender))
        else {
            continue;
        };
        by_room.entry(room).or_default().push((index, sender));
    }
    by_room
}

/// Turns one page of server results into [`SearchHit`]s.
///
/// - An edit stands for the message it edits (`event_id` is the original, so
///   "jump to message" lands on what the timeline shows) and shows its new
///   text; an original that the server reports with a bundled edit shows the
///   edited text too.
/// - Each message appears once per page: the server may match an edit and
///   its original, and with newest-first order the first hit is the newest
///   text.
/// - Redacted events and events without text are dropped.
/// - `room_hint` fills in a missing `room_id` (a room-scoped search).
pub(crate) fn resolve_hits(
    hits: Vec<RawHit>,
    room_hint: Option<&str>,
    highlights: &[String],
    term: &str,
) -> Vec<SearchHit> {
    let mut seen = HashSet::new();
    let mut resolved = Vec::with_capacity(hits.len());
    for RawHit {
        event,
        profile_name,
    } in hits
    {
        if event.unsigned.redacted_because.is_some() {
            continue;
        }
        let Some(room_id) = event.room_id.as_deref().or(room_hint) else {
            continue;
        };
        let Some(text) = event.current_text() else {
            continue;
        };
        // A file's hit is its name: nothing invisible may disguise it.
        let text = visible_text::clean(&text);
        let snippet = snippet(&text, highlights, term);
        if snippet.is_empty() {
            continue;
        }
        let event_id = event.replaces().unwrap_or(&event.event_id).to_owned();
        if !seen.insert(event_id.clone()) {
            continue;
        }
        let sender_name = profile_name
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| event.sender.clone());
        resolved.push(SearchHit {
            room_id: room_id.to_owned(),
            event_id,
            sender_id: event.sender,
            sender_name,
            timestamp_ms: event.origin_server_ts,
            snippet,
            trust: None,
        });
    }
    resolved
}

/// Gives the hits in `encrypted` rooms their warning: the server can only find
/// what it can read. `encrypted` has the time encryption was turned on, if it
/// is known.
fn warn_of_clear_hits(hits: &mut [SearchHit], encrypted: &HashMap<String, Option<u64>>) {
    for hit in hits {
        if let Some(since) = encrypted.get(&hit.room_id) {
            hit.trust = trust::clear_warning(trust::sent_by_time(hit.timestamp_ms, *since));
        }
    }
}

/// One line of plain text, at most [`SNIPPET_CHARS`] long, around the first
/// match: the server's `highlights` (the words it matched, stemmed forms
/// included) when one is found, else the words of `term`.
pub(crate) fn snippet(text: &str, highlights: &[String], term: &str) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let chars: Vec<char> = flat.chars().collect();
    if chars.len() <= SNIPPET_CHARS {
        return flat;
    }
    let start = match_position(&chars, highlights, term)
        .map_or(0, |at| at.saturating_sub(SNIPPET_LEAD))
        .min(chars.len() - SNIPPET_CHARS);
    let end = start + SNIPPET_CHARS;
    let mut out = String::with_capacity(SNIPPET_CHARS + 8);
    if start > 0 {
        out.push('…');
    }
    out.extend(chars[start..end].iter());
    let trimmed = out.trim_end().len();
    out.truncate(trimmed);
    if end < chars.len() {
        out.push('…');
    }
    out
}

/// Character index of the earliest case-insensitive match of any highlight or
/// term word.
fn match_position(chars: &[char], highlights: &[String], term: &str) -> Option<usize> {
    let lower: Vec<char> = chars.iter().map(|c| fold(*c)).collect();
    let find = |needles: &mut dyn Iterator<Item = &str>| {
        needles
            .filter(|needle| !needle.is_empty())
            .filter_map(|needle| {
                let needle: Vec<char> = needle.chars().map(fold).collect();
                lower
                    .windows(needle.len())
                    .position(|window| window == needle.as_slice())
            })
            .min()
    };
    find(&mut highlights.iter().map(String::as_str)).or_else(|| {
        find(&mut term.split_whitespace().map(|word| {
            word.trim_matches(|c: char| !c.is_alphanumeric())
                .trim_start_matches('-')
        }))
    })
}

/// Lowercases one character to one character, so indices stay aligned.
fn fold(c: char) -> char {
    let mut lower = c.to_lowercase();
    match (lower.next(), lower.next()) {
        (Some(single), None) => single,
        _ => c,
    }
}

#[cfg(test)]
mod tests {
    use matrix_sdk::ruma::api::error::{ErrorKind, LimitExceededErrorData};
    use matrix_sdk::ruma::serde::Raw;
    use matrix_sdk::test_utils::mocks::MatrixMockServer;
    use serde_json::json;

    use super::*;
    use crate::TrustReason;
    use crate::trust::server_tests::{ENCRYPTED_SINCE, joined_room, sync_room};

    fn raw(value: serde_json::Value, profile_name: Option<&str>) -> RawHit {
        RawHit {
            event: serde_json::from_value(value).unwrap(),
            profile_name: profile_name.map(str::to_owned),
        }
    }

    fn message(id: &str, sender: &str, ts: u64, body: &str) -> serde_json::Value {
        json!({
            "type": "m.room.message",
            "event_id": id,
            "room_id": "!room:example.org",
            "sender": sender,
            "origin_server_ts": ts,
            "content": { "msgtype": "m.text", "body": body },
        })
    }

    fn edit(id: &str, sender: &str, ts: u64, of: &str, body: &str) -> serde_json::Value {
        json!({
            "type": "m.room.message",
            "event_id": id,
            "room_id": "!room:example.org",
            "sender": sender,
            "origin_server_ts": ts,
            "content": {
                "msgtype": "m.text",
                "body": format!("* {body}"),
                "m.new_content": { "msgtype": "m.text", "body": body },
                "m.relates_to": { "rel_type": "m.replace", "event_id": of },
            },
        })
    }

    fn found(events: &[serde_json::Value], term: &str) -> Vec<(String, String)> {
        found_after(&[], events, term)
    }

    /// What a round with `events` finds after one with `newer` events.
    fn found_after(
        newer: &[serde_json::Value],
        events: &[serde_json::Value],
        term: &str,
    ) -> Vec<(String, String)> {
        let mut trail = Trail::default();
        trail.keep_edits(newer);
        let raw = history_hits(
            events,
            &trail.edits,
            term,
            Some(10),
            &HashSet::from(["@bad:x".to_owned()]),
        );
        resolve_hits(raw, Some("!room:example.org"), &[term.to_owned()], term)
            .into_iter()
            .map(|hit| (hit.event_id, hit.snippet))
            .collect()
    }

    fn one(id: &str, text: &str) -> Vec<(String, String)> {
        vec![(id.to_owned(), text.to_owned())]
    }

    #[test]
    fn history_hits_contain_the_whole_term_ignoring_case() {
        let events = [
            message("$b", "@alice:x", 30, "Der GROSSE Hund"),
            message("$a", "@alice:x", 20, "der kleine Hund"),
        ];
        assert_eq!(
            found(&events, " grosse hund "),
            one("$b", "Der GROSSE Hund")
        );
        assert_eq!(found(&events, "hund").len(), 2);
        assert!(found(&events, "kleine grosse").is_empty());
        assert!(found(&events, "  ").is_empty());
    }

    #[test]
    fn history_hits_read_as_their_bundled_edit_has_them() {
        let mut original = message("$a", "@alice:x", 20, "a cat");
        original["unsigned"] = json!({
            "m.relations": {"m.replace": edit("$e", "@alice:x", 30, "$a", "a dog")}
        });
        let events = [original];
        assert_eq!(found(&events, "dog"), one("$a", "a dog"));
        assert!(found(&events, "cat").is_empty());
    }

    #[test]
    fn history_hits_read_as_the_newest_edit_beside_them_has_them() {
        let events = [
            edit("$m", "@mallory:x", 50, "$a", "forged"),
            edit("$f", "@alice:x", 40, "$a", "a dog"),
            edit("$e", "@alice:x", 30, "$a", "a fish"),
            message("$a", "@alice:x", 20, "a cat"),
        ];
        assert_eq!(found(&events, "dog"), one("$a", "a dog"));
        for gone in ["cat", "fish", "forged"] {
            assert!(found(&events, gone).is_empty(), "{gone}");
        }
        // An edit is not found without its original: that is on an older page.
        assert!(found(&events[..3], "dog").is_empty());
    }

    #[test]
    fn a_history_round_knows_the_edits_of_the_newer_ones() {
        let newer = [
            message("$b", "@alice:x", 50, "another dog"),
            edit("$m", "@mallory:x", 45, "$a", "forged"),
            edit("$f", "@alice:x", 40, "$a", "a dog"),
        ];
        let older = [
            edit("$e", "@alice:x", 30, "$a", "a fish"),
            message("$a", "@alice:x", 20, "a cat"),
        ];
        // Only the message of this round: the newer one was found in its own.
        assert_eq!(found_after(&newer, &older, "dog"), one("$a", "a dog"));
        for gone in ["cat", "fish", "forged"] {
            assert!(found_after(&newer, &older, gone).is_empty(), "{gone}");
        }
    }

    #[test]
    fn history_rounds_add_up_to_one_page() {
        let hit = |id: &str, ts: u64| {
            resolve_hits(
                vec![raw(message(id, "@a:x", ts, "cat"), None)],
                None,
                &[],
                "cat",
            )
            .remove(0)
        };
        let mut page = HistoryPage {
            next: Some("start".into()),
            ..HistoryPage::default()
        };
        page.append(HistoryPage {
            hits: vec![hit("$c", 30), hit("$b", 20)],
            next: Some("t1".into()),
            searched_to_ms: Some(20),
            unreadable: 1,
            read: HashSet::from(["$c".into(), "$b".into()]),
        });
        assert_eq!(page.next.as_deref(), Some("t1"));
        page.append(HistoryPage {
            hits: vec![hit("$b", 20), hit("$a", 10)],
            next: None,
            searched_to_ms: Some(5),
            unreadable: 2,
            read: HashSet::from(["$b".into(), "$a".into()]),
        });
        assert_eq!(
            page,
            HistoryPage {
                hits: vec![hit("$c", 30), hit("$b", 20), hit("$a", 10)],
                next: None,
                searched_to_ms: Some(5),
                unreadable: 3,
                read: HashSet::from(["$a".into(), "$b".into(), "$c".into()]),
            }
        );
    }

    #[tokio::test]
    async fn a_history_round_ends_when_nobody_waits_for_it() {
        let (wanted, dropped) = oneshot::channel();
        assert_eq!(while_wanted(async { Ok(1) }, dropped).await.unwrap(), 1);
        drop(wanted);

        let (wanted, dropped) = oneshot::channel();
        let held = Arc::new(());
        let work = {
            let held = held.clone();
            async move {
                let _held = held;
                std::future::pending::<Result<()>>().await
            }
        };
        let round = tokio::spawn(while_wanted(work, dropped));
        tokio::task::yield_now().await;
        assert_eq!(Arc::strong_count(&held), 2);
        drop(wanted);
        assert!(round.await.unwrap().is_err());
        assert_eq!(Arc::strong_count(&held), 1);
    }

    #[test]
    fn history_hits_leave_out_what_the_timeline_does() {
        let mut redacted = message("$r", "@alice:x", 20, "a cat");
        redacted["unsigned"] = json!({"redacted_because": {"type": "m.room.redaction"}});
        let events = [
            redacted,
            message("$expired", "@alice:x", 9, "a cat"),
            message("$blocked", "@bad:x", 20, "a cat"),
        ];
        assert!(found(&events, "cat").is_empty());
        let file = json!({
            "type": "m.room.message",
            "event_id": "$f",
            "sender": "@alice:x",
            "origin_server_ts": 20,
            "content": {"msgtype": "m.file", "body": "cat.pdf", "url": "mxc://x/f"},
        });
        assert_eq!(found(&[file], "cat"), one("$f", "cat.pdf"));
    }

    #[test]
    fn only_messages_that_stayed_encrypted_count_as_unreadable() {
        let locked = |ts: u64| json!({"type": "m.room.encrypted", "origin_server_ts": ts});
        let mut deleted = locked(20);
        deleted["unsigned"] = json!({"redacted_because": {"type": "m.room.redaction"}});
        let events = [
            locked(20),
            locked(9),
            deleted,
            message("$a", "@a:x", 20, "hi"),
        ];
        assert_eq!(unreadable(&events, Some(10)), 1);
    }

    #[test]
    fn a_round_has_read_what_did_not_stay_encrypted() {
        let event = |id: &str, kind: &str| json!({"type": kind, "event_id": id});
        let mut deleted = event("$deleted", "m.room.encrypted");
        deleted["unsigned"] = json!({"redacted_because": {"type": "m.room.redaction"}});
        let events = [
            event("$read", "m.room.message"),
            event("$locked", "m.room.encrypted"),
            deleted,
        ];
        let read = HashSet::from(["$read".to_owned(), "$deleted".to_owned()]);
        assert_eq!(read_ids(&events), read);
    }

    fn stored(event: &serde_json::Value) -> TimelineEvent {
        TimelineEvent::from_plaintext(Raw::new(event).unwrap().cast_unchecked())
    }

    /// What is found among `events` as they are stored, with the events that come with it.
    fn found_stored(events: &[serde_json::Value], term: &str) -> (Vec<String>, Vec<String>) {
        let ignored = HashSet::from(["@bad:x".to_owned()]);
        let events = events.iter().map(stored).collect();
        let (hits, events) = stored_hits(events, term, Some(10), &ignored);
        (
            hits.into_iter().map(|hit| hit.event.event_id).collect(),
            events
                .iter()
                .map(|event| event.event_id().unwrap().to_string())
                .collect(),
        )
    }

    #[test]
    fn stored_messages_are_found_by_the_rules_of_the_history() {
        let mut redacted = message("$gone", "@alice:x", 25, "a cat");
        redacted["unsigned"] = json!({"redacted_because": {"type": "m.room.redaction"}});
        // The store has no order.
        let events = [
            message("$old", "@alice:x", 20, "an old cat"),
            redacted,
            message("$expired", "@alice:x", 9, "a cat"),
            edit("$e", "@alice:x", 50, "$edited", "a dog"),
            message("$new", "@bob:x", 40, "a new cat"),
            message("$edited", "@alice:x", 30, "a cat"),
            message("$blocked", "@bad:x", 35, "a cat"),
        ];
        let ids = |ids: &[&str]| -> Vec<String> { ids.iter().map(|id| (*id).into()).collect() };
        let both = ids(&["$new", "$old"]);
        assert_eq!(found_stored(&events, "cat"), (both.clone(), both));
        let edited = ids(&["$edited"]);
        assert_eq!(found_stored(&events, "dog"), (edited.clone(), edited));
        assert_eq!(found_stored(&events, "bird"), (Vec::new(), Vec::new()));
    }

    #[test]
    fn stored_edits_reach_the_chunks_of_older_messages() {
        let mut events = vec![message("$first", "@alice:x", 20, "a cat")];
        events.extend((0..STORED_CHUNK as u64).map(|n| {
            let id = format!("$between{n}");
            message(&id, "@bob:x", 30 + n, "nothing")
        }));
        events.push(edit("$e", "@alice:x", 9_000, "$first", "a dog"));
        assert_eq!(found_stored(&events, "dog").0, ["$first"]);
        assert!(found_stored(&events, "cat").0.is_empty());
    }

    #[test]
    fn a_common_word_finds_only_the_newest_stored_messages() {
        let newest = STORED_HITS as u64 + 20;
        let events: Vec<_> = (11..=newest)
            .map(|at| message(&format!("$e{at}"), "@alice:x", at, "a cat"))
            .collect();
        let (hits, events) = found_stored(&events, "cat");
        assert_eq!((hits.len(), events.len()), (STORED_HITS, STORED_HITS));
        assert_eq!(hits[0], format!("$e{newest}"));
    }

    #[tokio::test]
    async fn the_store_is_searched_with_its_deletions_and_warnings() {
        let server = MatrixMockServer::new().await;
        let client = server.client_builder().build().await;
        let sent = |id: &str, at| crate::trust::server_tests::message(id, at);
        let deletion = json!({
            "type": "m.room.redaction",
            "event_id": "$deletion",
            "sender": "@alice:example.org",
            "origin_server_ts": ENCRYPTED_SINCE + 1,
            "redacts": "$cat-gone",
            "content": { "redacts": "$cat-gone" },
        });
        let first = [
            sent("$cat-old", ENCRYPTED_SINCE - 2),
            sent("$cat-gone", ENCRYPTED_SINCE - 1),
        ];
        sync_room(&server, &client, "1", &first).await;
        // It comes after a gap, so the ones before are only in the store.
        let later = [
            deletion,
            sent("$dog", ENCRYPTED_SINCE + 2),
            sent("$cat-new", ENCRYPTED_SINCE + 3),
        ];
        sync_room(&server, &client, "2", &later).await;
        let room = joined_room(&client);
        let expected = [
            ("$cat-new".to_owned(), Some(TrustReason::SentInClear)),
            (
                "$cat-old".to_owned(),
                Some(TrustReason::MaybeBeforeEncryption),
            ),
        ];
        // The SDK stores what a sync brought beside it.
        let mut found = Vec::new();
        for _ in 0..600 {
            let hits = search_stored(&room, "cat".into(), None, HashSet::new()).await;
            found = hits
                .unwrap()
                .into_iter()
                .map(|hit| (hit.event_id, hit.trust.map(|warning| warning.reason)))
                .collect();
            if found == expected {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        assert_eq!(found, expected);
    }

    #[test]
    fn a_hit_shows_no_characters_that_disguise_a_name() {
        let hit = raw(
            message("$a", "@alice:example.org", 1, "invoice\u{202E}fdp.exe"),
            None,
        );
        let hits = resolve_hits(vec![hit], None, &[], "invoice");
        assert_eq!(hits[0].snippet, "invoicefdp.exe");
    }

    #[test]
    fn unnamed_senders_are_grouped_by_room() {
        let mut elsewhere = message("$c", "@alice:example.org", 3, "x");
        elsewhere["room_id"] = json!("!other:example.org");
        let mut no_room = message("$d", "@carol:example.org", 4, "x");
        no_room.as_object_mut().unwrap().remove("room_id");
        let hits = vec![
            raw(message("$a", "@alice:example.org", 1, "x"), None),
            raw(message("$b", "@bob:example.org", 2, "x"), Some("Bob")),
            raw(elsewhere, None),
            raw(no_room.clone(), None),
            raw(message("$e", "not a user", 5, "x"), None),
            raw(message("$f", "@alice:example.org", 6, "x"), None),
        ];
        let ids = |groups: &BTreeMap<OwnedRoomId, Vec<(usize, OwnedUserId)>>| {
            groups
                .iter()
                .map(|(room, senders)| {
                    let senders: Vec<_> = senders
                        .iter()
                        .map(|(index, user)| (*index, user.to_string()))
                        .collect();
                    (room.to_string(), senders)
                })
                .collect::<Vec<_>>()
        };
        let alice = "@alice:example.org".to_owned();
        assert_eq!(
            ids(&unnamed_senders(&hits, Some("!room:example.org"))),
            vec![
                ("!other:example.org".to_owned(), vec![(2, alice.clone())]),
                (
                    "!room:example.org".to_owned(),
                    vec![
                        (0, alice.clone()),
                        (3, "@carol:example.org".to_owned()),
                        (5, alice.clone()),
                    ]
                ),
            ]
        );
        // A hit without a room of its own and no searched room is skipped.
        let groups = unnamed_senders(&hits[3..4], None);
        assert!(groups.is_empty());
        let groups = unnamed_senders(&[raw(no_room, None)], Some("bad room"));
        assert!(groups.is_empty());
    }

    #[test]
    fn converts_a_plain_hit() {
        let hits = resolve_hits(
            vec![raw(
                message(
                    "$a",
                    "@alice:example.org",
                    1_700_000_000_000,
                    "hello   world\nagain",
                ),
                Some("Alice"),
            )],
            None,
            &[],
            "hello",
        );
        assert_eq!(
            hits,
            vec![SearchHit {
                room_id: "!room:example.org".into(),
                event_id: "$a".into(),
                sender_id: "@alice:example.org".into(),
                sender_name: "Alice".into(),
                timestamp_ms: 1_700_000_000_000,
                snippet: "hello world again".into(),
                trust: None,
            }]
        );
    }

    #[test]
    fn a_hit_from_after_encryption_was_turned_on_gets_a_mark() {
        let hits = [("!enc:x", 1_999), ("!enc:x", 2_000), ("!clear:x", 2_000)];
        let mut hits = hits.map(|(room, sent_ms)| SearchHit {
            room_id: room.into(),
            event_id: "$a".into(),
            sender_id: "@a:x".into(),
            sender_name: "A".into(),
            timestamp_ms: sent_ms,
            snippet: "text".into(),
            trust: None,
        });
        let encrypted = HashMap::from([("!enc:x".to_owned(), Some(2_000))]);
        warn_of_clear_hits(&mut hits, &encrypted);
        let reasons = hits.map(|hit| hit.trust.map(|warning| warning.reason));
        assert_eq!(
            reasons,
            [
                Some(TrustReason::MaybeBeforeEncryption),
                Some(TrustReason::SentInClear),
                None
            ]
        );
    }

    #[test]
    fn sender_name_falls_back_to_the_user_id() {
        let hits = resolve_hits(
            vec![
                raw(message("$a", "@alice:example.org", 1, "hi"), None),
                raw(message("$b", "@bob:example.org", 2, "hi"), Some("  ")),
            ],
            None,
            &[],
            "hi",
        );
        assert_eq!(hits[0].sender_name, "@alice:example.org");
        assert_eq!(hits[1].sender_name, "@bob:example.org");
    }

    #[test]
    fn room_hint_fills_a_missing_room_id() {
        let mut event = message("$a", "@alice:example.org", 1, "hi");
        event.as_object_mut().unwrap().remove("room_id");
        let hits = resolve_hits(
            vec![raw(event.clone(), None)],
            Some("!scoped:example.org"),
            &[],
            "hi",
        );
        assert_eq!(hits[0].room_id, "!scoped:example.org");
        // Without either the hit cannot be opened, so it is dropped.
        assert!(resolve_hits(vec![raw(event, None)], None, &[], "hi").is_empty());
    }

    #[test]
    fn an_edit_stands_for_its_original_with_the_new_text() {
        let hits = resolve_hits(
            vec![raw(
                edit("$e", "@alice:example.org", 5, "$a", "fixed typo"),
                None,
            )],
            None,
            &[],
            "typo",
        );
        assert_eq!(hits[0].event_id, "$a");
        assert_eq!(hits[0].snippet, "fixed typo");
    }

    #[test]
    fn a_message_matched_twice_appears_once_with_the_newest_text() {
        let hits = resolve_hits(
            vec![
                raw(edit("$e", "@alice:example.org", 5, "$a", "cats rule"), None),
                raw(message("$a", "@alice:example.org", 1, "cats drool"), None),
                raw(message("$b", "@bob:example.org", 0, "cats"), None),
            ],
            None,
            &[],
            "cats",
        );
        let ids: Vec<_> = hits.iter().map(|hit| hit.event_id.as_str()).collect();
        assert_eq!(ids, ["$a", "$b"]);
        assert_eq!(hits[0].snippet, "cats rule");
    }

    #[test]
    fn a_bundled_edit_from_the_sender_replaces_the_text() {
        let mut original = message("$a", "@alice:example.org", 1, "old text");
        original["unsigned"] = json!({
            "m.relations": {
                "m.replace": edit("$e", "@alice:example.org", 2, "$a", "new text"),
            }
        });
        let hits = resolve_hits(vec![raw(original.clone(), None)], None, &[], "text");
        assert_eq!(hits[0].snippet, "new text");

        // Someone else cannot edit Alice's message.
        original["unsigned"]["m.relations"]["m.replace"] =
            edit("$e", "@mallory:example.org", 2, "$a", "forged");
        let hits = resolve_hits(vec![raw(original, None)], None, &[], "text");
        assert_eq!(hits[0].snippet, "old text");
    }

    #[test]
    fn redacted_and_empty_events_are_dropped() {
        let mut redacted = message("$a", "@alice:example.org", 1, "secret");
        redacted["unsigned"] = json!({ "redacted_because": { "type": "m.room.redaction" } });
        let mut bodiless = message("$b", "@alice:example.org", 1, "");
        bodiless["content"] = json!({});
        let blank = message("$c", "@alice:example.org", 1, "  \n ");
        let hits = resolve_hits(
            vec![raw(redacted, None), raw(bodiless, None), raw(blank, None)],
            None,
            &[],
            "secret",
        );
        assert!(hits.is_empty());
    }

    #[test]
    fn reply_fallbacks_are_not_part_of_the_snippet() {
        let mut reply = message(
            "$r",
            "@bob:example.org",
            1,
            "> <@alice:example.org> where is the key?\n> second line\n\nunder the mat",
        );
        reply["content"]["m.relates_to"] = json!({ "m.in_reply_to": { "event_id": "$q" } });
        let hits = resolve_hits(vec![raw(reply, None)], None, &[], "mat");
        assert_eq!(hits[0].snippet, "under the mat");
    }

    #[test]
    fn a_hit_does_not_give_a_spoiler_away() {
        let mut spoiler = message("$s", "@bob:example.org", 1, "the winner is ||Dave||");
        spoiler["content"]["format"] = json!("org.matrix.custom.html");
        spoiler["content"]["formatted_body"] =
            json!("the winner is <span data-mx-spoiler>Dave</span>");
        let hits = resolve_hits(vec![raw(spoiler, None)], None, &[], "winner");
        assert_eq!(hits[0].snippet, "the winner is [Spoiler]");
    }

    #[test]
    fn short_text_is_the_whole_snippet() {
        assert_eq!(snippet(" a\n\tb ", &[], "a"), "a b");
    }

    #[test]
    fn long_text_is_cut_around_the_first_match() {
        let text = format!("{} needle {}", "x".repeat(300), "y".repeat(300));
        let cut = snippet(&text, &["needle".into()], "needle");
        assert!(cut.starts_with('…') && cut.ends_with('…'));
        assert!(cut.contains("needle"));
        assert_eq!(cut.chars().count(), SNIPPET_CHARS + 2);
        let lead = cut.find("needle").unwrap();
        assert_eq!(cut[..lead].chars().count(), 1 + SNIPPET_LEAD);
    }

    #[test]
    fn matches_are_case_insensitive_and_fall_back_to_term_words() {
        let text = format!("{} Needle {}", "x".repeat(300), "y".repeat(300));
        // No highlights from the server: the term's words are used.
        let cut = snippet(&text, &[], "NEEDLE");
        assert!(cut.contains("Needle"));
        // A highlight that is not in the text falls back to the term too.
        let cut = snippet(&text, &["absent".into()], "needle");
        assert!(cut.contains("Needle"));
    }

    #[test]
    fn a_match_near_the_end_keeps_a_full_snippet() {
        let text = format!("{} needle", "x".repeat(300));
        let cut = snippet(&text, &["needle".into()], "needle");
        assert!(cut.starts_with('…') && cut.ends_with("needle"));
        assert_eq!(cut.chars().count(), SNIPPET_CHARS + 1);
    }

    #[test]
    fn no_match_cuts_from_the_start() {
        let text = "é".repeat(400);
        let cut = snippet(&text, &[], "zzz");
        assert!(!cut.starts_with('…') && cut.ends_with('…'));
        assert_eq!(cut.chars().count(), SNIPPET_CHARS + 1);
    }

    #[test]
    fn failures_are_classified() {
        use SearchFailure::*;
        let limit = ErrorKind::LimitExceeded(LimitExceededErrorData::new());
        assert_eq!(
            SearchFailure::classify(Some(&limit), Some(429), "x"),
            RateLimited
        );
        assert_eq!(
            SearchFailure::classify(Some(&ErrorKind::Unrecognized), Some(400), "x"),
            Unsupported
        );
        assert_eq!(SearchFailure::classify(None, Some(404), "x"), Unsupported);
        assert_eq!(SearchFailure::classify(None, Some(405), "x"), Unsupported);
        assert_eq!(
            SearchFailure::classify(Some(&ErrorKind::Forbidden), Some(403), "x"),
            Forbidden
        );
        assert_eq!(
            SearchFailure::classify(Some(&ErrorKind::Unknown), Some(500), "boom"),
            Other("boom".into())
        );
        assert_eq!(
            SearchFailure::classify(None, None, "offline"),
            Other("offline".into())
        );
    }

    #[test]
    fn failure_wording() {
        use SearchFailure::*;
        assert_eq!(EmptyQuery.message(), "Enter something to search for.");
        assert_eq!(
            BadRoom.message(),
            "That room cannot be searched: its ID is not valid."
        );
        assert_eq!(
            RateLimited.message(),
            "The server asks you to slow down. Try again in a moment."
        );
        assert_eq!(
            Unsupported.message(),
            "Your homeserver does not support message search."
        );
        assert_eq!(
            Forbidden.message(),
            "You cannot search this room. You may have left it."
        );
        assert_eq!(
            Other("boom".into()).message(),
            "Message search failed: boom"
        );
    }
}
